//! Native compilation through the Linux sandbox or an unsandboxed host backend.
mod backend;
pub use backend::{Backend, managed_bin_dir};
mod diagnostics;
pub use diagnostics::{Diagnostic, parse_diagnostics};
mod engine;
pub(crate) use backend::{find_in_path, find_tectonic, sandbox_tools_present};
pub use engine::Engine;
pub(crate) use engine::job_name;
mod native;
pub use native::{Compilation, NativeCompiler, NativeError};
mod protocol;
mod sandbox;
mod worker;
pub use worker::worker_main;
mod detection;
pub use detection::detect_engine;
