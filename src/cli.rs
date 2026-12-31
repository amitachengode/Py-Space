use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "pyspace", version, about = "A fast Python project manager", long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Scaffold a new Python project
    Init(InitArgs),
    /// Add a dependency
    Add(AddArgs),
    /// Remove a dependency
    Remove(RemoveArgs),
    /// Install locked dependencies into .venv
    Sync(SyncArgs),
    /// Run a command inside the project environment
    Run(RunArgs),
    /// Run an isolated Python CLI tool in a cached environment
    Tool(ToolArgs),
    /// Create the project virtualenv
    Venv(VenvArgs),
    /// Resolve dependencies and write the lockfile
    Lock(LockArgs),
    /// Show the current project's manifest info
    Show(ShowArgs),
    /// Show the locked dependency tree
    Tree(TreeArgs),
    /// Export locked packages as a requirements.txt pin list
    Export(ExportArgs),
    /// Show locked packages with newer versions available
    Outdated,
    /// Upgrade dependencies to the latest compatible versions
    Upgrade(UpgradeArgs),
    /// Print shell commands that activate the project environment
    Activate,
    /// Spawn an interactive shell inside the project environment
    Shell,
    /// Show which Python interpreter the project resolves to and why
    Which,
    /// Generate, install, or remove shell completions
    Completions(CompletionsArgs),
    /// List discovered Python interpreters
    Python(PythonArgs),
    /// Show package metadata from the package index
    Info(InfoArgs),
    /// Manage the global package cache
    Cache(CacheArgs),
    /// Build sdist/wheel distributions or standalone binaries (--binary)
    Build(BuildArgs),
    /// Upload dist/ artifacts to a package index
    Publish(PublishArgs),
    /// Manage automatic package-specific .gitignore rules
    Gitignore(GitignoreArgs),
    /// Check for and apply updates to the pyspace binary
    #[command(name = "self")]
    SelfCmd(SelfArgs),
    /// Check for and apply updates to the pyspace binary (alias for `self update`)
    Update(UpdateArgs),
}

#[derive(Args, Debug)]
pub struct InitArgs {
    /// Project name (defaults to directory name)
    pub name: Option<String>,
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// Package requirement, e.g. `requests` or `requests>=2.0`
    pub package: String,
    /// Add to dev dependencies
    #[arg(long)]
    pub dev: bool,
    /// Show what would change without editing the manifest or lockfile
    /// (may still clone git dependencies to read their metadata)
    #[arg(long)]
    pub dry_run: bool,
    /// Skip automatic .gitignore rule updates for this invocation
    #[arg(long)]
    pub no_gitignore: bool,
}

#[derive(Args, Debug)]
pub struct RemoveArgs {
    /// Package name to remove
    pub package: String,
    /// Show what would be removed without writing anything
    #[arg(long)]
    pub dry_run: bool,
    /// Keep managed .gitignore entries for the removed package
    #[arg(long)]
    pub keep_gitignore: bool,
}

#[derive(Args, Debug)]
pub struct SyncArgs {
    /// Show what would be installed without writing .venv or .gitignore
    #[arg(long)]
    pub dry_run: bool,
    /// Fail if pyspace.lock is out of date with pyproject.toml
    #[arg(long)]
    pub locked: bool,
    /// Additional dependency group to install (repeatable)
    #[arg(long = "group", value_name = "NAME")]
    pub group: Vec<String>,
    /// Do not include the default `dev` dependency group
    #[arg(long)]
    pub no_default_groups: bool,
    /// Use cached metadata and artifacts only (never touch the network)
    #[arg(long)]
    pub offline: bool,
}

#[derive(Args, Debug)]
pub struct RunArgs {
    /// Extra package(s) to resolve into a cached ephemeral environment
    /// (repeatable; does not modify pyproject.toml or pyspace.lock)
    #[arg(long = "with", value_name = "PACKAGE")]
    pub with: Vec<String>,
    /// Additional dependency group to include (repeatable)
    #[arg(long = "group", value_name = "NAME")]
    pub group: Vec<String>,
    /// Do not include the default `dev` dependency group
    #[arg(long)]
    pub no_default_groups: bool,
    /// Command and arguments to run inside the environment.
    /// With no command, runs `src/main.py` with the project interpreter.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Args, Debug)]
pub struct ToolArgs {
    #[command(subcommand)]
    pub action: ToolAction,
}

#[derive(Subcommand, Debug)]
pub enum ToolAction {
    /// Run a CLI tool in an isolated cached environment
    Run(ToolRunArgs),
}

#[derive(Args, Debug)]
pub struct ToolRunArgs {
    /// Package (and optional version specifier) providing the tool
    pub package: String,
    /// Arguments passed to the tool
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub args: Vec<String>,
}

#[derive(Args, Debug)]
pub struct TreeArgs {
    /// Only show dev dependencies
    #[arg(long)]
    pub dev: bool,
    /// Additional dependency group to show (repeatable)
    #[arg(long = "group", value_name = "NAME")]
    pub group: Vec<String>,
    /// Do not include the default `dev` dependency group
    #[arg(long)]
    pub no_default_groups: bool,
}

#[derive(Args, Debug)]
pub struct ExportArgs {
    /// Write requirements to a file instead of stdout
    #[arg(long, short)]
    pub output: Option<std::path::PathBuf>,
    /// Only export dev dependencies
    #[arg(long)]
    pub dev: bool,
    /// Include dev dependencies alongside regular ones
    #[arg(long)]
    pub with_dev: bool,
    /// Additional dependency group to export (repeatable)
    #[arg(long = "group", value_name = "NAME")]
    pub group: Vec<String>,
    /// Do not include the default `dev` dependency group
    #[arg(long)]
    pub no_default_groups: bool,
    /// Include SHA-256 hashes from pyspace.lock in requirements output
    #[arg(long, overrides_with = "no_hashes")]
    pub hashes: bool,
    /// Omit hashes from requirements output (default)
    #[arg(long, overrides_with = "hashes")]
    pub no_hashes: bool,
}

#[derive(Args, Debug)]
pub struct UpgradeArgs {
    /// Packages to upgrade (default: all locked packages)
    pub packages: Vec<String>,
}

#[derive(Args, Debug)]
pub struct CompletionsArgs {
    /// Shell to generate completions for (defaults to auto-detected shell)
    #[arg(value_enum)]
    pub shell: Option<crate::completions::Shell>,
    /// Print the generated completion script to stdout without writing files
    #[arg(long, conflicts_with = "uninstall")]
    pub print: bool,
    /// Overwrite an existing completion file even if already installed
    #[arg(long)]
    pub force: bool,
    /// Print the detected shell, target path, and planned action without editing files
    #[arg(long)]
    pub dry_run: bool,
    /// Remove the installed completion file and managed profile lines
    #[arg(long)]
    pub uninstall: bool,
}

#[derive(Args, Debug)]
pub struct VenvArgs {
    /// Python interpreter path or version
    #[arg(long)]
    pub python: Option<String>,
    /// Recreate the virtualenv if it already exists
    #[arg(long)]
    pub clear: bool,
}

#[derive(Args, Debug)]
pub struct LockArgs {
    /// No effect: lock always resolves to the latest compatible versions
    #[arg(long)]
    pub upgrade: bool,
    /// Fail if pyspace.lock is missing or out of date without rewriting it
    #[arg(long)]
    pub check: bool,
    /// Use cached metadata and artifacts only (never touch the network)
    #[arg(long)]
    pub offline: bool,
}

#[derive(Args, Debug)]
pub struct ShowArgs {}

#[derive(Args, Debug)]
pub struct PythonArgs {
    #[command(subcommand)]
    pub action: Option<PythonAction>,
}

#[derive(Subcommand, Debug)]
pub enum PythonAction {
    /// Install a standalone CPython build (e.g. `3.12` or `3.12.1`)
    Install {
        /// Version spec: `3`, `3.12`, or `3.12.1`
        #[arg(value_name = "SPEC")]
        version: String,
    },
    /// Pin this project to a Python version (writes `.python-version`)
    Use {
        /// Version spec: `3`, `3.12`, or `3.12.1`
        #[arg(value_name = "SPEC")]
        version: String,
    },
    /// Remove a pyspace-managed Python install (e.g. `3.12` or `3.12.1`)
    Uninstall {
        /// Version spec: `3`, `3.12`, or `3.12.1`
        #[arg(value_name = "SPEC")]
        version: String,
    },
}

#[derive(Args, Debug)]
pub struct InfoArgs {
    /// Package name to look up
    pub package: String,
    /// Package index URL (default: PyPI, or PYPI_INDEX_URL)
    #[arg(long)]
    pub index_url: Option<String>,
}

#[derive(Args, Debug)]
pub struct BuildArgs {
    /// Only build the sdist
    #[arg(long)]
    pub sdist: bool,
    /// Only build the wheel
    #[arg(long)]
    pub wheel: bool,
    /// Output directory (default: dist/)
    #[arg(long)]
    pub out_dir: Option<std::path::PathBuf>,
    /// Python interpreter for the build backend
    #[arg(long)]
    pub python: Option<String>,
    /// Build a standalone executable instead of sdist/wheel
    #[arg(long)]
    pub binary: bool,
    /// Entry point script for --binary (default: src/main.py)
    #[arg(long, alias = "entry-point", value_name = "PATH")]
    pub entry: Option<std::path::PathBuf>,
    /// Bundler backend for --binary (default: pyinstaller)
    #[arg(long, value_enum)]
    pub backend: Option<crate::binary_builder::Backend>,
    /// Install the selected bundler into .venv when missing (default)
    #[arg(long, overrides_with = "no_auto_install")]
    pub auto_install: bool,
    /// Fail if the selected bundler is not already installed in .venv
    #[arg(long, overrides_with = "auto_install")]
    pub no_auto_install: bool,
    /// Build mode for --binary: onedir or onefile (default: onedir)
    #[arg(long, value_enum)]
    pub mode: Option<crate::binary_builder::Mode>,
    /// Output directory for --binary artifacts (default: dist/binaries)
    #[arg(long)]
    pub output: Option<std::path::PathBuf>,
    /// Package the built binary as .tar.gz (Unix) or .zip (Windows)
    #[arg(long)]
    pub archive: bool,
    /// Write SHA256SUMS for the built binary/archive
    #[arg(long)]
    pub checksum: bool,
    /// Remove previous binary build output before building
    #[arg(long)]
    pub clean: bool,
    /// Print the resolved plan and commands without executing them
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct PublishArgs {
    /// Upload endpoint (default: PyPI legacy API; e.g. TestPyPI:
    /// https://test.pypi.org/legacy/)
    #[arg(long)]
    pub repository: Option<String>,
    /// Print the upload plan without network writes
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct CacheArgs {
    #[command(subcommand)]
    pub action: CacheAction,
}

#[derive(Subcommand, Debug)]
pub enum CacheAction {
    /// Remove the entire cache (wheels, metadata, build envs, git clones)
    Clean,
    /// Show cache contents summary
    Status,
    /// Print the resolved cache directory path
    Dir,
    /// Remove stale cache entries without touching active environments
    Prune,
}

#[derive(Args, Debug)]
pub struct GitignoreArgs {
    #[command(subcommand)]
    pub action: GitignoreAction,
}

#[derive(Args, Debug)]
pub struct SelfArgs {
    #[command(subcommand)]
    pub action: SelfAction,
}

#[derive(Subcommand, Debug)]
pub enum SelfAction {
    /// Check for a newer release, verify its checksum, and update pyspace
    Update(UpdateArgs),
}

#[derive(Args, Debug, Clone)]
pub struct UpdateArgs {
    /// Print current and latest versions without downloading or modifying files
    #[arg(long)]
    pub check: bool,
    /// Release channel to consider
    #[arg(long, value_enum, default_value_t = crate::self_update::Channel::Stable)]
    pub channel: crate::self_update::Channel,
    /// Override the detected platform target triple (for inspection or tests)
    #[arg(long, value_name = "TRIPLE")]
    pub target: Option<String>,
    /// Bypass managed-install warnings or re-apply the current version
    #[arg(long)]
    pub force: bool,
    /// Skip network calls and report cached update status if available
    #[arg(long)]
    pub offline: bool,
    /// Resolve target, release metadata, asset URLs, and replacement plan only
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Subcommand, Debug)]
pub enum GitignoreAction {
    /// Force-refresh the remote gitignore rule registry cache
    Sync,
    /// Show gitignore registry cache status and managed project entries
    Status,
    /// Re-scan project dependencies and apply missing managed .gitignore rules
    Apply {
        /// Only show what would change
        #[arg(long)]
        dry_run: bool,
    },
}
