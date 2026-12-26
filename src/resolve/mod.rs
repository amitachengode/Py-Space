use std::collections::BTreeMap;
use std::pin::Pin;
use std::str::FromStr;

use futures_util::StreamExt;
use pep440_rs::{Version, VersionSpecifiers};
use pep508_rs::marker::MarkerEnvironment;
use pep508_rs::{ExtraName, Requirement, VersionOrUrl};
use thiserror::Error;

use crate::pypi::{DistFile, MetadataSource, PackageMetadata, PyPiError};

/// Maximum concurrent metadata prefetches issued by the resolver.
const PREFETCH_CONCURRENCY: usize = 16;

#[derive(Debug, Error)]
pub enum ResolveError {
    #[error("invalid requirement `{0}`: {1}")]
    BadRequirement(String, String),
    #[error("URL requirements are not supported yet: `{0}`")]
    UrlRequirement(String),
    #[error("package `{0}` not found on index")]
    PackageNotFound(String),
    #[error("no version of `{0}` satisfies `{1}`")]
    NoCandidate(String, String),
    #[error("conflicting requirements for `{0}`: {1}")]
    Conflict(String, String),
    #[error(
        "dependency metadata unavailable for `{0}=={1}`; refusing to resolve without transitive dependencies"
    )]
    DependencyMetadataUnavailable(String, String),
    #[error("index error: {0}")]
    Index(#[from] PyPiError),
}

/// Where a resolved package's source lives when it isn't an index
/// release — a local directory or a git checkout.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PackageSource {
    /// Absolute path to a local source tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<std::path::PathBuf>,
    /// `git+` URL (without the `git+` prefix) of a git checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
}

/// A fully-resolved package pin (map key holds the normalized name).
#[derive(Debug, Clone)]
pub struct ResolvedPackage {
    pub version: String,
    /// Distribution files published for this version.
    pub files: Vec<DistFile>,
    /// `Requires-Dist` entries for this version (best effort; may be empty
    /// when the index doesn't expose per-version deps).
    pub requires_dist: Vec<String>,
    /// Non-index source (`path`/`git` dep); `None` for index packages.
    pub source: Option<PackageSource>,
}

#[derive(Debug, Default)]
pub struct Resolution {
    /// normalized name -> pin
    pub packages: BTreeMap<String, ResolvedPackage>,
}

/// Marker environment for the target interpreter. Platform fields describe
/// the build host — correct for local venvs.
pub fn marker_env(python: &crate::python::Version) -> MarkerEnvironment {
    let full = format!("{}.{}.{}", python.major, python.minor, python.patch);
    let short = format!("{}.{}", python.major, python.minor);
    let (os_name, platform_system, sys_platform) = if cfg!(target_os = "windows") {
        ("nt", "Windows", "win32")
    } else if cfg!(target_os = "macos") {
        ("posix", "Darwin", "darwin")
    } else {
        ("posix", "Linux", "linux")
    };
    let platform_machine = if cfg!(target_os = "windows") {
        match std::env::consts::ARCH {
            "x86_64" => "AMD64",
            "aarch64" => "ARM64",
            "x86" => "x86",
            other => other,
        }
    } else {
        match std::env::consts::ARCH {
            "x86" => "i686",
            "arm" => "armv7l",
            "powerpc64" => "ppc64le",
            other => other,
        }
    };
    pep508_rs::marker::MarkerEnvironmentBuilder {
        implementation_name: "cpython",
        implementation_version: &full,
        os_name,
        platform_machine,
        platform_python_implementation: "CPython",
        platform_release: "",
        platform_system,
        platform_version: "",
        python_full_version: &full,
        python_version: &short,
        sys_platform,
    }
    .try_into()
    .expect("marker env builder with static values")
}

fn parse_req(raw: &str) -> Result<Requirement, ResolveError> {
    Requirement::parse(raw, std::path::Path::new("/")).map_err(|e| {
        ResolveError::BadRequirement(
            crate::source::redact_credentials(raw),
            crate::source::redact_credentials(&e.to_string()),
        )
    })
}

fn req_name(req: &Requirement) -> String {
    crate::pypi::normalize_name(req.name.as_ref())
}

/// Does `version_str` satisfy the requirement's specifier?
fn specifier_matches(req: &Requirement, version_str: &str) -> bool {
    match &req.version_or_url {
        None => true,
        Some(VersionOrUrl::VersionSpecifier(specs)) => Version::from_str(version_str)
            .map(|v| specs.contains(&v))
            .unwrap_or(false),
        Some(VersionOrUrl::Url(_)) => false,
    }
}

/// Does any file for this version support the target python?
fn python_compatible(files: &[DistFile], python: &crate::python::Version) -> bool {
    let py = format!("{}.{}.{}", python.major, python.minor, python.patch);
    let Ok(pv) = Version::from_str(&py) else {
        return true;
    };
    files.iter().any(|f| {
        let Some(rp) = &f.requires_python else {
            return true;
        };
        match VersionSpecifiers::from_str(rp) {
            Ok(specs) => specs.contains(&pv),
            Err(_) => true, // unparseable requires-python: don't filter
        }
    })
}

/// Fetch (or reuse cached) metadata for a package name.
async fn get_meta<M: MetadataSource + ?Sized>(
    state: &mut ResolveState<'_, '_, M>,
    name: &str,
) -> Result<PackageMetadata, ResolveError> {
    if let Some(m) = state.meta_cache.get(name) {
        return Ok(m.clone());
    }
    let meta = state
        .source
        .package_metadata(name)
        .await
        .map_err(|e| match e {
            PyPiError::NotFound(_) => ResolveError::PackageNotFound(name.to_string()),
            other => ResolveError::Index(other),
        })?;
    state.meta_cache.insert(name.to_string(), meta.clone());
    Ok(meta)
}

/// Does the requirement's specifier itself reference a pre/dev release?
/// pip/uv only consider unstable versions when explicitly requested.
fn specifier_allows_prerelease(req: &Requirement) -> bool {
    let Some(VersionOrUrl::VersionSpecifier(specs)) = &req.version_or_url else {
        return false;
    };
    specs.iter().any(|s| {
        let text = s.to_string();
        let vpart = text
            .trim_start_matches(|c: char| "=<>!~*,. ".contains(c))
            .trim_end_matches(".*")
            .trim();
        Version::from_str(vpart)
            .map(|v| !v.is_stable())
            .unwrap_or(false)
    })
}

/// Candidate versions for `req`, newest first (PEP 440 order).
/// Pre/dev releases are excluded unless the specifier asks for them.
async fn candidate_versions<M: MetadataSource + ?Sized>(
    state: &mut ResolveState<'_, '_, M>,
    req: &Requirement,
) -> Result<Vec<String>, ResolveError> {
    let name = req_name(req);
    let meta = get_meta(state, &name).await?;
    let allow_pre = specifier_allows_prerelease(req);

    let mut versions: Vec<String> = meta
        .releases
        .iter()
        .filter(|(v, files)| {
            specifier_matches(req, v)
                && python_compatible(files, state.python)
                && (allow_pre
                    || Version::from_str(v)
                        .map(|ver| ver.is_stable())
                        .unwrap_or(true))
        })
        .map(|(v, _)| v.clone())
        .collect();
    versions.sort_by(|a, b| match (Version::from_str(a), Version::from_str(b)) {
        (Ok(va), Ok(vb)) => vb.cmp(&va),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    });
    Ok(versions)
}

/// Raw `Requires-Dist` strings of `meta` at `version`. Per-version entries
/// win; the latest release falls back to the JSON API's top-level
/// `requires_dist`. Other versions ask the index for that release's own
/// metadata — without it the resolver would treat "deps unknown" as
/// "no deps" and could pin a version with missing transitive requirements.
async fn raw_deps_of<M: MetadataSource + ?Sized>(
    source: &M,
    meta: &PackageMetadata,
    name: &str,
    version: &str,
) -> Result<Vec<String>, ResolveError> {
    if let Some(raw) = meta.requires_dist_by_version.get(version) {
        return Ok(raw.clone());
    }
    if meta.latest_version() == Some(version) {
        return Ok(meta.requires_dist.clone());
    }
    source
        .version_requires_dist(name, version)
        .await?
        .ok_or_else(|| {
            ResolveError::DependencyMetadataUnavailable(name.to_string(), version.to_string())
        })
}

fn parse_deps(raw: &[String]) -> Vec<Requirement> {
    raw.iter().filter_map(|s| parse_req(s).ok()).collect()
}

struct ResolveState<'a, 'b, M: MetadataSource + ?Sized> {
    source: &'a M,
    python: &'b crate::python::Version,
    env: &'b MarkerEnvironment,
    chosen: BTreeMap<String, ResolvedPackage>,
    /// Extras already expanded for each chosen package, so requesting the
    /// same package again with additional extras pulls in only the new deps.
    active_extras: BTreeMap<String, Vec<ExtraName>>,
    meta_cache: BTreeMap<String, PackageMetadata>,
}

/// Warm `state.meta_cache` for `names` concurrently (bounded). Failures are
/// ignored here and surface when the resolver actually requests that
/// package, preserving deterministic error selection.
async fn prefetch_metadata<M>(state: &mut ResolveState<'_, '_, M>, names: &[String])
where
    M: MetadataSource + ?Sized + Sync + Send,
{
    let source = state.source;
    let mut seen = std::collections::BTreeSet::new();
    let pending: Vec<String> = names
        .iter()
        .filter(|n| !state.meta_cache.contains_key(*n) && seen.insert((*n).clone()))
        .cloned()
        .collect();
    if pending.is_empty() {
        return;
    }
    let results: Vec<(String, Result<PackageMetadata, PyPiError>)> =
        futures_util::stream::iter(pending)
            .map(|name| async move {
                let res = source.package_metadata(&name).await;
                (name, res)
            })
            .buffer_unordered(PREFETCH_CONCURRENCY)
            .collect()
            .await;
    for (name, res) in results {
        if let Ok(meta) = res {
            state.meta_cache.insert(name, meta);
        }
    }
}

/// Resolve `requirements` (PEP 508 strings) for `python`. Deterministic:
/// candidates are tried newest-first and output is sorted by name.
pub async fn resolve<M>(
    source: &M,
    requirements: &[String],
    python: &crate::python::Version,
) -> Result<Resolution, ResolveError>
where
    M: MetadataSource + ?Sized + Sync + Send,
{
    let env = marker_env(python);
    // Top-level requirements are evaluated with no active extras; transitive
    // requirements are filtered against the parent package's extras before
    // they are queued.
    let mut queue: Vec<Requirement> = requirements
        .iter()
        .map(|r| parse_req(r))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|r| r.evaluate_markers(&env, &[]))
        .collect();
    let mut state = ResolveState {
        source,
        python,
        env: &env,
        chosen: BTreeMap::new(),
        active_extras: BTreeMap::new(),
        meta_cache: BTreeMap::new(),
    };
    let names: Vec<String> = queue.iter().map(req_name).collect();
    prefetch_metadata(&mut state, &names).await;
    resolve_queue(&mut state, &mut queue).await?;
    Ok(Resolution {
        packages: state.chosen,
    })
}

fn resolve_queue<'a, 'b, M>(
    state: &'a mut ResolveState<'b, 'b, M>,
    queue: &'a mut Vec<Requirement>,
) -> Pin<Box<dyn std::future::Future<Output = Result<(), ResolveError>> + Send + 'a>>
where
    M: MetadataSource + ?Sized + Sync + Send + 'b,
{
    Box::pin(async move {
        while let Some(req) = queue.pop() {
            if matches!(req.version_or_url, Some(VersionOrUrl::Url(_))) {
                return Err(ResolveError::UrlRequirement(
                    crate::source::redact_credentials(&req.to_string()),
                ));
            }
            let name = req_name(&req);
            if let Some((version, raw_deps)) = state
                .chosen
                .get(&name)
                .map(|p| (p.version.clone(), p.requires_dist.clone()))
            {
                if !specifier_matches(&req, &version) {
                    return Err(ResolveError::Conflict(
                        name,
                        format!("already pinned to {version}"),
                    ));
                }
                // A later requirement may ask for extras on an already
                // chosen package — resolve just the newly enabled deps.
                if !req.extras.is_empty() {
                    let known = state.active_extras.get(&name).cloned().unwrap_or_default();
                    let new_extras: Vec<ExtraName> = req
                        .extras
                        .iter()
                        .filter(|e| !known.contains(e))
                        .cloned()
                        .collect();
                    if !new_extras.is_empty() {
                        state
                            .active_extras
                            .entry(name.clone())
                            .or_default()
                            .extend(new_extras.iter().cloned());
                        let deps: Vec<Requirement> = parse_deps(&raw_deps)
                            .into_iter()
                            .filter(|d| d.evaluate_markers(state.env, &new_extras))
                            .collect();
                        let dep_names: Vec<String> = deps.iter().map(req_name).collect();
                        queue.extend(deps);
                        prefetch_metadata(state, &dep_names).await;
                    }
                }
                continue;
            }

            let versions = candidate_versions(state, &req).await?;
            if versions.is_empty() {
                return Err(ResolveError::NoCandidate(
                    name.clone(),
                    req.version_or_url
                        .as_ref()
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "*".into()),
                ));
            }

            // Extras requested of THIS package gate its `extra ==` deps.
            let parent_extras = req.extras.clone();
            let mut last_err = None;
            let mut pinned = false;
            for version in versions {
                let meta = get_meta(state, &name).await?;
                let raw_deps = raw_deps_of(state.source, &meta, &name, &version).await?;
                let snapshot_chosen = state.chosen.clone();
                let snapshot_extras = state.active_extras.clone();
                // Insert provisionally before resolving dependencies so a
                // dependency cycle back to this package terminates instead
                // of recursing forever.
                state.chosen.insert(
                    name.clone(),
                    ResolvedPackage {
                        version: version.clone(),
                        files: meta.releases.get(&version).cloned().unwrap_or_default(),
                        requires_dist: raw_deps.clone(),
                        source: None,
                    },
                );
                if !parent_extras.is_empty() {
                    state
                        .active_extras
                        .insert(name.clone(), parent_extras.clone());
                }
                let mut sub_queue: Vec<Requirement> = parse_deps(&raw_deps)
                    .into_iter()
                    .filter(|d| d.evaluate_markers(state.env, &parent_extras))
                    .collect();

                let sub_names: Vec<String> = sub_queue.iter().map(req_name).collect();
                prefetch_metadata(state, &sub_names).await;
                match resolve_queue(state, &mut sub_queue).await {
                    Ok(()) => {
                        pinned = true;
                        break;
                    }
                    Err(e) => {
                        state.chosen = snapshot_chosen; // backtrack
                        state.active_extras = snapshot_extras;
                        last_err = Some(e);
                    }
                }
            }
            if !pinned {
                return Err(
                    last_err.unwrap_or_else(|| ResolveError::NoCandidate(name.clone(), "*".into()))
                );
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pypi::{DistFile, PyPiError};
    use std::collections::BTreeMap;

    /// In-memory metadata source for offline tests.
    struct MockSource {
        packages: BTreeMap<String, PackageMetadata>,
    }

    impl MockSource {
        fn new() -> Self {
            Self {
                packages: BTreeMap::new(),
            }
        }
        fn add(&mut self, name: &str, versions: &[(&str, &[&str])]) {
            // versions: (version, requires_dist entries)
            let mut releases = BTreeMap::new();
            let mut by_ver = BTreeMap::new();
            for (v, deps) in versions {
                releases.insert(
                    v.to_string(),
                    vec![DistFile {
                        filename: format!("{name}-{v}-py3-none-any.whl"),
                        url: String::new(),
                        sha256: None,
                        requires_python: None,
                        packagetype: "bdist_wheel".into(),
                    }],
                );
                by_ver.insert(v.to_string(), deps.iter().map(|s| s.to_string()).collect());
            }
            self.packages.insert(
                name.to_string(),
                PackageMetadata {
                    name: name.to_string(),
                    releases,
                    requires_dist: versions
                        .last()
                        .map(|(_, d)| d.iter().map(|s| s.to_string()).collect())
                        .unwrap_or_default(),
                    requires_dist_by_version: by_ver,
                },
            );
        }
    }

    impl MetadataSource for MockSource {
        async fn package_metadata(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
            let normalized = crate::pypi::normalize_name(name);
            self.packages
                .get(&normalized)
                .or_else(|| self.packages.get(name))
                .cloned()
                .ok_or_else(|| PyPiError::NotFound(name.to_string()))
        }
    }

    fn py() -> crate::python::Version {
        crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        }
    }

    #[tokio::test]
    async fn resolves_simple_chain() {
        let mut src = MockSource::new();
        src.add("a", &[("1.0", &[])]);
        src.add("b", &[("2.0", &["a>=1.0"]), ("1.0", &[])]);
        let res = resolve(&src, &["b".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "1.0");
        assert_eq!(res.packages["b"].version, "2.0");
    }

    #[tokio::test]
    async fn respects_version_specifiers() {
        let mut src = MockSource::new();
        src.add("a", &[("2.0", &[]), ("1.0", &[])]);
        let res = resolve(&src, &["a<2".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "1.0");
    }

    #[tokio::test]
    async fn conflict_is_error() {
        let mut src = MockSource::new();
        src.add("a", &[("1.0", &[]), ("2.0", &[])]);
        src.add("b", &[("1.0", &["a==1.0"])]);
        src.add("c", &[("1.0", &["a==2.0"])]);
        let err = resolve(&src, &["b".into(), "c".into()], &py())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ResolveError::Conflict(..) | ResolveError::NoCandidate(..)
        ));
    }

    #[tokio::test]
    async fn resolves_extras_dependencies() {
        let mut src = MockSource::new();
        src.add("dep", &[("1.0", &[])]);
        src.add(
            "pkg",
            &[(
                "1.0",
                &["base", "dep; extra == 'cli'", "missing; extra == 'other'"],
            )],
        );
        src.add("base", &[("1.0", &[])]);
        let res = resolve(&src, &["pkg[cli]".into()], &py()).await.unwrap();
        assert!(res.packages.contains_key("dep"));
        assert!(res.packages.contains_key("base"));
        assert!(!res.packages.contains_key("missing"));
    }

    #[tokio::test]
    async fn handles_dependency_cycles() {
        let mut src = MockSource::new();
        src.add("a", &[("1.0", &["b"])]);
        src.add("b", &[("1.0", &["a"])]);
        let res = resolve(&src, &["a".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "1.0");
        assert_eq!(res.packages["b"].version, "1.0");
    }

    #[tokio::test]
    async fn markers_filter_deps() {
        let mut src = MockSource::new();
        src.add("a", &[("1.0", &[])]);
        src.add(
            "b",
            &[(
                "1.0",
                &["a; python_version >= '3.10'", "a; python_version < '3.0'"],
            )],
        );
        let res = resolve(&src, &["b".into()], &py()).await.unwrap();
        assert!(res.packages.contains_key("a"));
    }

    #[tokio::test]
    async fn filters_by_requires_python() {
        let mut src = MockSource::new();
        src.add("a", &[("2.0", &[]), ("1.0", &[])]);
        // Mark 2.0's files as requiring python >=3.13 (target is 3.12).
        let meta = src.packages.get_mut("a").unwrap();
        for f in meta.releases.get_mut("2.0").unwrap() {
            f.requires_python = Some(">=3.13".into());
        }
        let res = resolve(&src, &["a".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "1.0");
    }

    #[tokio::test]
    async fn excludes_prereleases_by_default() {
        let mut src = MockSource::new();
        src.add("a", &[("0.28.0", &[]), ("1.0.dev6", &[])]);
        let res = resolve(&src, &["a>=0.27".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "0.28.0");
    }

    #[tokio::test]
    async fn allows_prerelease_when_specified() {
        let mut src = MockSource::new();
        src.add("a", &[("0.28.0", &[]), ("1.0.dev6", &[])]);
        let res = resolve(&src, &["a>=1.0.dev1".into()], &py()).await.unwrap();
        assert_eq!(res.packages["a"].version, "1.0.dev6");
    }

    struct MissingDepsSource;

    impl MetadataSource for MissingDepsSource {
        async fn package_metadata(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
            if name != "a" {
                return Err(PyPiError::NotFound(name.to_string()));
            }
            let mut releases = BTreeMap::new();
            for version in ["2.0", "1.0"] {
                releases.insert(
                    version.to_string(),
                    vec![DistFile {
                        filename: format!("a-{version}-py3-none-any.whl"),
                        url: String::new(),
                        sha256: None,
                        requires_python: None,
                        packagetype: "bdist_wheel".into(),
                    }],
                );
            }
            Ok(PackageMetadata {
                name: "a".into(),
                releases,
                requires_dist: Vec::new(),
                requires_dist_by_version: BTreeMap::new(),
            })
        }
    }

    #[tokio::test]
    async fn unknown_per_version_dependency_metadata_is_an_error() {
        let err = resolve(&MissingDepsSource, &["a<2".into()], &py())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ResolveError::DependencyMetadataUnavailable(ref n, ref v) if n == "a" && v == "1.0"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn unknown_package_errors() {
        let src = MockSource::new();
        let err = resolve(&src, &["nope".into()], &py()).await.unwrap_err();
        assert!(matches!(err, ResolveError::PackageNotFound(_)));
    }

    #[tokio::test]
    async fn deterministic_output() {
        let mut src = MockSource::new();
        src.add("a", &[("1.0", &[])]);
        src.add("b", &[("1.0", &["a"])]);
        src.add("c", &[("1.0", &["a", "b"])]);
        let r1 = resolve(&src, &["c".into(), "b".into()], &py())
            .await
            .unwrap();
        let r2 = resolve(&src, &["b".into(), "c".into()], &py())
            .await
            .unwrap();
        assert_eq!(
            r1.packages.keys().collect::<Vec<_>>(),
            r2.packages.keys().collect::<Vec<_>>()
        );
    }
}
