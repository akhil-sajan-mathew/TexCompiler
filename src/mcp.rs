//! `texcompiler mcp`: a Model Context Protocol server on stdio, so AI harnesses
//! can compile LaTeX, read errors and look at pages. Every path stays inside `--root`.
use crate::cli::{self, CompileArgs, without_verbatim_prefix};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::Deserialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{process::Command, sync::Semaphore};

const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
const MAX_LOG_TAIL_BYTES: u64 = 256 * 1024;

#[derive(Clone)]
pub struct TexServer {
    root: PathBuf,
    worker: PathBuf,
    /// Compiles share two slots, so a looping agent cannot start dozens of TeX runs.
    slots: Arc<Semaphore>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CompileParams {
    /// Main .tex file, or a folder containing main.tex, relative to the project root.
    pub path: String,
    /// pdflatex, xelatex, lualatex or auto (default: detected from the source).
    pub engine: Option<String>,
    /// sandbox, local, tectonic or auto (default).
    pub backend: Option<String>,
    /// Wall-clock limit in seconds (default 300, max 600).
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenderParams {
    /// PDF path relative to the project root, usually the `pdf` returned by compile_latex.
    pub pdf: String,
    /// 1-based page number (default 1).
    pub page: Option<u32>,
    /// Resolution in dots per inch (default 100, max 200).
    pub dpi: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LogParams {
    /// Log path relative to the project root, usually the `log` returned by compile_latex.
    pub log: String,
    /// How many trailing lines to return (default 200, max 2000).
    pub tail_lines: Option<usize>,
}

fn failure(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

impl TexServer {
    /// `root` must exist; it is canonicalized so containment checks are exact.
    pub fn new(root: &Path, worker: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            root: without_verbatim_prefix(root.canonicalize()?),
            worker,
            slots: Arc::new(Semaphore::new(2)),
        })
    }

    /// Resolve a client-supplied path and refuse anything outside the project root.
    fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        let candidate = self.root.join(path);
        let resolved = candidate
            .canonicalize()
            .map(without_verbatim_prefix)
            .map_err(|error| format!("cannot open {path}: {error}"))?;
        if resolved.starts_with(&self.root) {
            Ok(resolved)
        } else {
            Err(format!(
                "{path} is outside the project root {}",
                self.root.display()
            ))
        }
    }
}

#[tool_router]
impl TexServer {
    #[tool(
        description = "Compile a LaTeX project to PDF. Returns ok, pdf and log paths, pages, engine, backend, isolated, and diagnostics [{file, line, message}] to fix. Writes <main>.pdf and <main>.log beside the main file. Backends other than sandbox run TeX unsandboxed."
    )]
    async fn compile_latex(
        &self,
        Parameters(params): Parameters<CompileParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let input = match self.resolve(&params.path) {
            Ok(input) => input,
            Err(message) => return Ok(failure(message)),
        };
        let args = CompileArgs {
            input,
            engine: params.engine.unwrap_or_else(|| "auto".into()),
            backend: params.backend.unwrap_or_else(|| "auto".into()),
            out: None,
            json: true,
            timeout: params.timeout_seconds.unwrap_or(300),
        };
        let _permit = self
            .slots
            .acquire()
            .await
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let (_, report) = cli::run_compile(args, self.worker.clone()).await;
        let ok = report.ok;
        let mut value = serde_json::to_value(&report)
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        // Paths relative to the root read better and work for clients in any folder.
        for key in ["pdf", "log"] {
            if let Some(path) = value[key].as_str().map(PathBuf::from)
                && let Ok(relative) = path.strip_prefix(&self.root)
            {
                value[key] = relative.to_string_lossy().replace('\\', "/").into();
            }
        }
        Ok(if ok {
            CallToolResult::structured(value)
        } else {
            CallToolResult::structured_error(value)
        })
    }

    #[tool(
        description = "Render one page of a PDF under the project root to a PNG image, to check layout. Needs pdftoppm (Poppler) or mutool (MuPDF) on PATH."
    )]
    async fn render_pdf_page(
        &self,
        Parameters(params): Parameters<RenderParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pdf = match self.resolve(&params.pdf) {
            Ok(pdf) if pdf.extension().is_some_and(|ext| ext == "pdf") => pdf,
            Ok(_) => return Ok(failure("only .pdf files can be rendered")),
            Err(message) => return Ok(failure(message)),
        };
        let page = params.page.unwrap_or(1).max(1).to_string();
        let dpi = params.dpi.unwrap_or(100).clamp(36, 200).to_string();
        let scratch = tempfile::tempdir()
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let png = scratch.path().join("page.png");
        let mut command = if let Some(tool) = crate::compiler::find_in_path("pdftoppm") {
            let mut command = Command::new(tool);
            command
                .args(["-png", "-singlefile", "-r", &dpi, "-f", &page, "-l", &page])
                .arg(&pdf)
                .arg(scratch.path().join("page"));
            command
        } else if let Some(tool) = crate::compiler::find_in_path("mutool") {
            let mut command = Command::new(tool);
            command
                .args(["draw", "-r", &dpi, "-o"])
                .arg(&png)
                .arg(&pdf)
                .arg(&page);
            command
        } else {
            return Ok(failure(
                "no PDF renderer found: install Poppler (pdftoppm) or MuPDF (mutool) and put it on PATH",
            ));
        };
        let output = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output();
        let output = match tokio::time::timeout(Duration::from_secs(60), output).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => return Ok(failure(format!("renderer failed to start: {error}"))),
            Err(_) => return Ok(failure("rendering timed out")),
        };
        if !output.status.success() || !png.is_file() {
            return Ok(failure(format!(
                "could not render page {page}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let bytes = std::fs::read(&png)
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        if bytes.len() > MAX_PNG_BYTES {
            return Ok(failure("page image too large; use a lower dpi"));
        }
        Ok(CallToolResult::success(vec![ContentBlock::image(
            STANDARD.encode(bytes),
            "image/png",
        )]))
    }

    #[tool(
        description = "Read the end of a compile log under the project root, when diagnostics are not enough."
    )]
    async fn read_log(
        &self,
        Parameters(params): Parameters<LogParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let log = match self.resolve(&params.log) {
            Ok(log) if log.extension().is_some_and(|ext| ext == "log") => log,
            Ok(_) => return Ok(failure("only .log files can be read")),
            Err(message) => return Ok(failure(message)),
        };
        let lines = params.tail_lines.unwrap_or(200).clamp(1, 2000);
        let text = tokio::task::spawn_blocking(move || tail(&log, lines))
            .await
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        Ok(match text {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(error) => failure(format!("cannot read log: {error}")),
        })
    }

    #[tool(
        description = "Report which compile backends and engines work on this machine, with install hints."
    )]
    async fn doctor(&self) -> Result<CallToolResult, ErrorData> {
        let report = tokio::task::spawn_blocking(cli::doctor_report)
            .await
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let value = serde_json::to_value(report)
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        Ok(CallToolResult::structured(value))
    }
}

/// The last `lines` lines of at most the final 256 KiB of a file.
fn tail(path: &Path, lines: usize) -> std::io::Result<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(MAX_LOG_TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.take(MAX_LOG_TAIL_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

#[tool_handler(
    name = "texcompiler",
    instructions = "Compile LaTeX projects to PDF. Edit .tex files with your own file tools, call compile_latex with the main file, fix each diagnostic at its file and line, and compile again. Use render_pdf_page to check how a page looks, read_log when diagnostics are not enough, and doctor when no compiler is available. Paths are relative to the project root."
)]
impl ServerHandler for TexServer {}

/// Serve MCP on stdin/stdout until the client disconnects.
///
/// # Errors
/// Returns startup or transport errors.
pub async fn serve(root: &Path, worker: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let server = TexServer::new(root, worker)
        .map_err(|error| format!("cannot use project root {}: {error}", root.display()))?;
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_outside_the_root_are_refused() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/main.tex"), "x").unwrap();
        std::fs::write(outer.path().join("secret.log"), "x").unwrap();
        let server = TexServer::new(&root, PathBuf::from("unused")).unwrap();
        assert!(server.resolve("sub/main.tex").is_ok());
        assert!(server.resolve("sub/../sub/main.tex").is_ok());
        assert!(server.resolve("../secret.log").is_err());
        let absolute = outer.path().join("secret.log");
        assert!(server.resolve(absolute.to_str().unwrap()).is_err());
        assert!(server.resolve("missing.tex").is_err());
    }

    #[test]
    fn tail_returns_the_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.log");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert_eq!(tail(&path, 2).unwrap(), "two\nthree");
        assert_eq!(tail(&path, 10).unwrap(), "one\ntwo\nthree");
    }
}
