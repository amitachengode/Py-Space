//! Global pyspace configuration (`$XDG_CONFIG_HOME/pyspace/config.toml`).
//!
//! User-level settings that apply across all projects. Currently only
//! per-package `.gitignore` patterns are supported:
//!
//! ```toml
//! [gitignore]
//! myapp = ["myapp/secrets.toml", "myapp/credentials.toml"]
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

/// Global config file path: `$XDG_CONFIG_HOME/pyspace/config.toml` or
/// `~/.config/pyspace/config.toml`.
pub fn path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Upload credentials file: `$XDG_CONFIG_HOME/pyspace/credentials.toml`.
pub fn credentials_path() -> PathBuf {
    config_dir().join("credentials.toml")
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pyspace")
}

/// Parsed global config. Package names under `[gitignore]` are normalized
/// at load time so lookups are case/underscore-insensitive.
#[derive(Debug, Default, Deserialize)]
pub struct GlobalConfig {
    #[serde(default)]
    pub gitignore: BTreeMap<String, Vec<String>>,
}

/// Load the global config; missing or malformed files yield defaults.
pub fn load() -> GlobalConfig {
    load_from(&path())
}

fn load_from(path: &PathBuf) -> GlobalConfig {
    let Ok(text) = std::fs::read_to_string(path) else {
        return GlobalConfig::default();
    };
    match toml::from_str::<GlobalConfig>(&text) {
        Ok(mut cfg) => {
            // Normalize package keys once so lookups don't have to.
            cfg.gitignore = cfg
                .gitignore
                .into_iter()
                .map(|(k, v)| (crate::pypi::normalize_name(&k), v))
                .collect();
            cfg
        }
        Err(e) => {
            eprintln!("warning: ignoring malformed {}: {e}", path.display());
            GlobalConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_default() {
        let cfg = load_from(&PathBuf::from("/nonexistent/pyspace-config.toml"));
        assert!(cfg.gitignore.is_empty());
    }

    #[test]
    fn parses_gitignore_table_and_normalizes_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[gitignore]\nMy_App = [\"secrets.toml\"]\nrequests = [\".netrc\"]\n",
        )
        .unwrap();
        let cfg = load_from(&path);
        assert_eq!(
            cfg.gitignore.get("my-app"),
            Some(&vec!["secrets.toml".to_string()])
        );
        assert_eq!(
            cfg.gitignore.get("requests"),
            Some(&vec![".netrc".to_string()])
        );
    }

    #[test]
    fn malformed_file_yields_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "not [valid toml").unwrap();
        assert!(load_from(&path).gitignore.is_empty());
    }
}
