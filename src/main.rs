#![forbid(unsafe_code)]

use std::{env, error::Error};
use texcompiler::{compiler::Backend, config::ServiceConfig};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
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
    let listener = tokio::net::TcpListener::bind(config.bind).await?;
    tracing::info!(address = %listener.local_addr()?, backend = backend.name(), "Rust service listening");
    let worker = env::var_os("TEXCOMPILER_WORKER")
        .map(std::path::PathBuf::from)
        .unwrap_or(
            env::current_exe()?
                .with_file_name(format!("texcompiler-worker{}", env::consts::EXE_SUFFIX)),
        );
    let app = texcompiler::backend_router(worker, backend, config.token).await;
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
