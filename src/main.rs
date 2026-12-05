#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use std::{env, error::Error, path::PathBuf, process::ExitCode};
use texcompiler::{
    cli::{self, CompileArgs},
    compiler::Backend,
    config::ServiceConfig,
};
use tracing_subscriber::EnvFilter;

/// LaTeX to PDF: an HTTP service with a browser IDE, and a command line for people and AI agents.
#[derive(Parser)]
#[command(name = "texcompiler", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the HTTP service and browser IDE (the default). Configured by TEXCOMPILER_* variables.
    Serve {
        /// Watch this folder (or main .tex file), recompile on every change and show the
        /// PDF with its errors at /preview. Loopback addresses only.
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Compile a .tex file (or a folder with main.tex) to PDF.
    ///
    /// Exit codes: 0 success, 1 document error or timeout, 2 invalid input, 3 no usable compiler.
    Compile(CompileArgs),
    /// Show which backends and engines work here, with install hints.
    Doctor {
        /// Print one JSON object instead of text.
        #[arg(long)]
        json: bool,
        /// Download the pinned, checksum-verified Tectonic and cache its TeX packages.
        #[arg(long)]
        install_tectonic: bool,
    },
    /// Serve the Model Context Protocol on stdio for AI harnesses (Claude Code, Cursor, Codex...).
    Mcp {
        /// Project root; every path a client sends must stay inside it [default: current folder].
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Internal: the compile worker started by the service. Not for direct use.
    #[command(hide = true)]
    Worker,
}

fn main() -> ExitCode {
    let command = Cli::parse()
        .command
        .unwrap_or(Commands::Serve { project: None });
    // The worker speaks JSON on stdout and may run inside the sandbox: no runtime, no logging.
    if let Commands::Worker = command {
        return match texcompiler::compiler::worker_main() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start runtime: {error}");
            return ExitCode::from(cli::EXIT_UNAVAILABLE);
        }
    };
    let worker = match worker_path() {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("error: cannot locate this executable: {error}");
            return ExitCode::from(cli::EXIT_UNAVAILABLE);
        }
    };
    runtime.block_on(async move {
        match command {
            Commands::Compile(args) => ExitCode::from(cli::compile(args, worker).await),
            Commands::Doctor {
                json,
                install_tectonic,
            } => ExitCode::from(cli::doctor(json, install_tectonic, worker).await),
            Commands::Mcp { root } => {
                let root = root.unwrap_or_else(|| PathBuf::from("."));
                match texcompiler::mcp::serve(&root, worker).await {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("error: {error}");
                        ExitCode::FAILURE
                    }
                }
            }
            Commands::Serve { project } => match serve(worker, project).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            },
            Commands::Worker => unreachable!("handled before the runtime starts"),
        }
    })
}

/// This same executable runs as the worker unless TEXCOMPILER_WORKER names another.
fn worker_path() -> std::io::Result<PathBuf> {
    match env::var_os("TEXCOMPILER_WORKER") {
        Some(path) => Ok(PathBuf::from(path)),
        None => env::current_exe(),
    }
}

async fn serve(worker: PathBuf, project: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let read = |name| match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error),
    };
    let config = ServiceConfig::parse(
        read("TEXCOMPILER_BIND")?.as_deref(),
        read("PORT")?.as_deref(),
        read("TEXCOMPILER_API_TOKEN")?,
    )?;
    let backend = match read("TEXCOMPILER_BACKEND")?.as_deref() {
        None | Some("" | "auto") => Backend::detect().unwrap_or_else(|| {
            tracing::warn!(
                "no sandbox, TeX distribution or Tectonic found; compilation unavailable"
            );
            Backend::Sandbox
        }),
        Some(name) => name.parse::<Backend>()?,
    };
    if !backend.isolated()
        && !config.bind.ip().is_loopback()
        && read("TEXCOMPILER_ALLOW_UNSANDBOXED")?.as_deref() != Some("1")
    {
        return Err(format!(
            "the {} backend is unsandboxed; bind to loopback, use the sandbox backend, \
             or set TEXCOMPILER_ALLOW_UNSANDBOXED=1 for trusted documents only",
            backend.name()
        )
        .into());
    }
    if !backend.isolated() {
        tracing::warn!(
            backend = backend.name(),
            "TeX runs unsandboxed; compile trusted documents only"
        );
    }
    let preview = match project {
        Some(project) => {
            if !config.bind.ip().is_loopback() {
                return Err("--project serves local files; bind to a loopback address".into());
            }
            let (root, main) = cli::resolve_input(&project)?;
            Some(texcompiler::preview::router(
                root.join(main),
                backend,
                worker.clone(),
            ))
        }
        None => None,
    };
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    let address = listener.local_addr()?;
    tracing::info!(%address, backend = backend.name(), "Rust service listening");
    let mut app = texcompiler::backend_router(worker, backend, config.token).await;
    if let Some(preview) = preview {
        tracing::info!("live preview at http://{address}/preview");
        app = app.merge(preview);
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            #[cfg(unix)]
            {
                let terminate =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
                if let Ok(mut terminate) = terminate {
                    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
                    return;
                }
            }
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
