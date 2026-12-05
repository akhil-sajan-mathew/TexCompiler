//! LaTeX to PDF: HTTP service and browser IDE, command line, and isolated or host compile workers.
#![forbid(unsafe_code)]

mod api;
pub mod cli;
pub mod config;
pub mod mcp;
pub mod preview;

/// Build the versioned foundation routes without enabling compilation.
pub fn router() -> axum::Router {
    api::router()
}

pub mod compiler;
pub mod workspace;

/// Build the usable experimental service, probing worker isolation on startup.
/// Use on loopback with trusted documents while production hardening continues.
pub async fn native_router(worker: std::path::PathBuf) -> axum::Router {
    api::native_router(compiler::NativeCompiler::new(worker), None).await
}

/// Build a native service with an optional deployment authentication token.
pub async fn configured_router(worker: std::path::PathBuf, token: Option<String>) -> axum::Router {
    api::native_router(compiler::NativeCompiler::new(worker), token).await
}

/// Build the service on a chosen backend. Host backends are unsandboxed:
/// expose them only on loopback, for trusted documents.
pub async fn backend_router(
    worker: std::path::PathBuf,
    backend: compiler::Backend,
    token: Option<String>,
) -> axum::Router {
    api::native_router(
        compiler::NativeCompiler::with_backend(worker, backend),
        token,
    )
    .await
}
