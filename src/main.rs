mod cli;
mod project;
mod pypi;
mod python;
mod resolve;
mod venv;

use anyhow::Result;
use clap::Parser;
use cli::Commands;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = cli::Cli::parse();

    match cli.command {
        Commands::Init(args) => {
            let name = args.name.unwrap_or_else(|| {
                std::env::current_dir()
                    .ok()
                    .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "project".to_string())
            });
            let path = project::init(&std::env::current_dir()?, &name)?;
            println!("Created {}", path.display());
            Ok(())
        }
        Commands::Show(args) => {
            let _ = args;
            let project = project::load(&std::env::current_dir()?)?;
            println!("name: {}", project.project.name);
            println!(
                "version: {}",
                project.project.version.as_deref().unwrap_or("(none)")
            );
            println!("root: {}", project.root.display());
            println!("manifest: {}", project.manifest_path.display());
            println!(
                "python: {}",
                project.pyspace.python.as_deref().unwrap_or("(default)")
            );
            println!("dependencies: {}", project.project.dependencies.len());
            for dep in &project.project.dependencies {
                println!("  - {dep}");
            }
            for (group, deps) in &project.project.optional_dependencies {
                println!("optional[{group}]:");
                for dep in deps {
                    println!("  - {dep}");
                }
            }
            if !project.pyspace.dev_dependencies.is_empty() {
                println!("dev-dependencies:");
                for dep in &project.pyspace.dev_dependencies {
                    println!("  - {dep}");
                }
            }
            Ok(())
        }
        Commands::Add(args) => cli::stub("add", &args),
        Commands::Remove(args) => cli::stub("remove", &args),
        Commands::Sync(args) => cli::stub("sync", &args),
        Commands::Run(args) => cli::run_stub(&args),
        Commands::Venv(args) => {
            let cwd = std::env::current_dir()?;
            let root = project::find_project_root(&cwd)?;
            if venv::exists(&root)
                && !args.clear
                && let Some(prev) = venv::recorded_interpreter(&root)
            {
                println!(
                    "Existing venv uses {} ({})",
                    prev.path.display(),
                    prev.version
                );
            }
            if args.clear {
                venv::clear(&root)?;
            }
            let interpreter = python::select_with(&root, args.python.as_deref())?;
            let v = venv::create(&root, &interpreter)?;
            println!(
                "Created venv at {} using {} ({})",
                v.path.display(),
                interpreter.path.display(),
                v.interpreter_version
            );
            println!("Venv python: {}", v.python.display());
            Ok(())
        }
        Commands::Lock(args) => {
            let _ = args;
            let cwd = std::env::current_dir()?;
            let project = project::load(&cwd)?;
            let root = project::find_project_root(&cwd)?;
            let interpreter = python::select_with(&root, project.pyspace.python.as_deref())?;
            let client = pypi::PyPiClient::new(None)?;
            let mut reqs = project.project.dependencies.clone();
            reqs.extend(project.pyspace.dev_dependencies.iter().cloned());
            let resolution = resolve::resolve(&client, &reqs, &interpreter.version).await?;
            println!("resolved {} packages:", resolution.packages.len());
            for (name, pkg) in &resolution.packages {
                println!("  {name} == {} ({} files)", pkg.version, pkg.files.len());
            }
            Ok(())
        }
        Commands::Python(args) => {
            let _ = args;
            let interpreters = python::discover();
            if interpreters.is_empty() {
                println!("No Python interpreters found.");
            }
            for i in &interpreters {
                println!("{}  {}  {}", i.version, i.implementation, i.path.display());
            }
            let cwd = std::env::current_dir()?;
            match python::select(&cwd) {
                Ok(sel) => println!("selected: {} ({})", sel.path.display(), sel.version),
                Err(e) => println!("selected: none ({e})"),
            }
            Ok(())
        }
        Commands::Info(args) => {
            use pypi::MetadataSource;
            let client = pypi::PyPiClient::new(args.index_url.clone())?;
            let meta = MetadataSource::package_metadata(&client, &args.package).await?;
            println!("name: {}", meta.name);
            println!("versions: {}", meta.releases.len());
            for (version, files) in meta.releases.iter().rev().take(10) {
                let wheels = files
                    .iter()
                    .filter(|f| f.packagetype == "bdist_wheel")
                    .count();
                println!("  {version}  ({} files, {wheels} wheels)", files.len());
            }
            if meta.releases.len() > 10 {
                println!("  ... and {} more", meta.releases.len() - 10);
            }
            if let Some((latest, files)) = meta.releases.iter().next_back() {
                println!("latest: {latest}");
                for f in files.iter().take(5) {
                    let rp = f.requires_python.as_deref().unwrap_or("any");
                    println!("  {}  requires-python: {rp}", f.filename);
                }
            }
            if !meta.requires_dist.is_empty() {
                println!("requires-dist (latest):");
                for dep in &meta.requires_dist {
                    println!("  - {dep}");
                }
            }
            Ok(())
        }
    }
}
