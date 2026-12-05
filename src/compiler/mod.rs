//! Native compilation through the Linux sandbox or an unsandboxed host backend.
mod backend;
pub use backend::Backend;
mod diagnostics;
pub use diagnostics::{Diagnostic, parse_diagnostics};
mod engine;
pub use engine::Engine;
mod native;
pub use native::{Compilation, NativeCompiler, NativeError};
mod protocol;
mod sandbox;
mod worker;
pub use worker::worker_main;
mod detection;
pub use detection::detect_engine;
