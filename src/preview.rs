//! Live preview for `texcompiler serve --project DIR`: watch a folder on disk,
//! recompile when it changes, and show the PDF and errors at `/preview`.
//! Made for working beside an AI agent that edits the files.
use crate::{
    cli::{self, CompileArgs},
    compiler::Backend,
};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const POLL: Duration = Duration::from_millis(500);
/// Edits must stay unchanged this long before a compile starts (editors save in bursts).
const SETTLE: Duration = Duration::from_millis(300);

#[derive(Default)]
struct Status {
    /// Increments after every finished compile.
    version: u64,
    /// Version of the last successful compile, whose PDF is served.
    pdf_version: u64,
    compiling: bool,
    report: Option<Value>,
    pdf: Option<Arc<Vec<u8>>>,
}

#[derive(Clone)]
struct Preview {
    main: PathBuf,
    status: Arc<Mutex<Status>>,
}

/// Routes for the preview, with its watcher started in the background.
/// `main` must be the resolved main .tex file; its folder is watched.
pub fn router(main: PathBuf, backend: Backend, worker: PathBuf) -> Router {
    let preview = Preview {
        main,
        status: Arc::default(),
    };
    tokio::spawn(watch(preview.clone(), backend, worker));
    Router::new()
        .route("/preview", get(page))
        .route("/preview/status", get(status))
        .route("/preview/pdf", get(pdf))
        .layer(middleware::from_fn(local_host_only))
        .with_state(preview)
}

/// Refuse requests whose Host is not this machine: a web page that rebinds its own
/// domain to 127.0.0.1 must not be able to read the preview.
async fn local_host_only(request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    if matches!(name, "localhost" | "127.0.0.1" | "[::1]") {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "preview is only served to localhost").into_response()
    }
}

async fn page() -> Html<&'static str> {
    Html(PAGE)
}

async fn status(State(preview): State<Preview>) -> Json<Value> {
    let status = preview.status.lock().expect("preview status lock");
    Json(json!({
        "main": preview.main.display().to_string(),
        "version": status.version,
        "pdf_version": status.pdf_version,
        "compiling": status.compiling,
        "report": status.report,
    }))
}

async fn pdf(State(preview): State<Preview>) -> Response {
    let pdf = preview
        .status
        .lock()
        .expect("preview status lock")
        .pdf
        .clone();
    match pdf {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "application/pdf"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes.as_ref().clone(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "no successful compile yet").into_response(),
    }
}

/// Size and modification time of every file a compile would read, or why it failed.
type Snapshot = Result<Vec<(String, u64, Option<SystemTime>)>, String>;

fn snapshot(root: &Path, output: &Path) -> Snapshot {
    let (files, _) = cli::project_files(root, output)?;
    Ok(files
        .into_iter()
        .map(|(relative, path)| {
            let meta = std::fs::metadata(path).ok();
            (
                relative,
                meta.as_ref().map_or(0, std::fs::Metadata::len),
                meta.and_then(|meta| meta.modified().ok()),
            )
        })
        .collect())
}

// shortcut: polls the folder every 500 ms instead of OS file events; fine for
// projects within the 256-file limit. Upgrade to the `notify` crate if CPU use shows.
async fn watch(preview: Preview, backend: Backend, worker: PathBuf) {
    let root = preview
        .main
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let job = crate::compiler::job_name(
        preview
            .main
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("main.tex"),
    )
    .to_owned();
    let output = root.join(format!("{job}.pdf"));
    let take = |root: PathBuf, output: PathBuf| {
        tokio::task::spawn_blocking(move || snapshot(&root, &output))
    };
    let mut compiled: Option<Snapshot> = None;
    loop {
        let Ok(current) = take(root.clone(), output.clone()).await else {
            return;
        };
        if compiled.as_ref() != Some(&current) {
            tokio::time::sleep(SETTLE).await;
            let Ok(settled) = take(root.clone(), output.clone()).await else {
                return;
            };
            if settled == current {
                compile(&preview, backend, &worker).await;
                compiled = Some(settled);
            }
            continue;
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn compile(preview: &Preview, backend: Backend, worker: &Path) {
    preview
        .status
        .lock()
        .expect("preview status lock")
        .compiling = true;
    let args = CompileArgs {
        input: preview.main.clone(),
        engine: "auto".into(),
        backend: backend.name().into(),
        out: None,
        json: true,
        timeout: 300,
    };
    let (_, report) = cli::run_compile(args, worker.to_path_buf()).await;
    let value = serde_json::to_value(&report).unwrap_or(Value::Null);
    let pdf = if report.ok {
        match value["pdf"].as_str().map(PathBuf::from) {
            Some(path) => tokio::task::spawn_blocking(move || std::fs::read(path))
                .await
                .ok()
                .and_then(Result::ok),
            None => None,
        }
    } else {
        None
    };
    let mut status = preview.status.lock().expect("preview status lock");
    status.version += 1;
    status.compiling = false;
    if let Some(pdf) = pdf {
        status.pdf = Some(Arc::new(pdf));
        status.pdf_version = status.version;
    }
    status.report = Some(value);
}

const PAGE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>TexCompiler live preview</title>
<style>
  html, body { margin: 0; height: 100%; background: #1e1e1e; color: #ddd;
    font: 14px system-ui, sans-serif; }
  body { display: flex; flex-direction: column; }
  header { display: flex; gap: 10px; align-items: center; padding: 8px 12px;
    background: #252526; border-bottom: 1px solid #333; }
  #dot { width: 10px; height: 10px; border-radius: 50%; background: #888; flex: none; }
  #dot.ok { background: #3fb950; } #dot.err { background: #f85149; } #dot.busy { background: #d29922; }
  #file { margin-left: auto; color: #9da5b4; font-family: ui-monospace, monospace;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  #errors { margin: 0; padding: 6px 12px; list-style: none; max-height: 30vh; overflow: auto;
    background: #3a1d1f; border-bottom: 1px solid #5a2a2d; }
  #errors li { padding: 2px 0; font-family: ui-monospace, monospace; }
  #frame { flex: 1; border: 0; width: 100%; background: #525659; }
  #empty { flex: 1; display: grid; place-items: center; color: #999; }
</style>
</head>
<body>
<header>
  <span id="dot" aria-hidden="true"></span>
  <strong id="state" role="status" aria-live="polite">Starting...</strong>
  <span id="file"></span>
</header>
<ul id="errors" aria-label="Compile errors" hidden></ul>
<iframe id="frame" title="PDF preview" hidden></iframe>
<div id="empty">Waiting for the first successful compile...</div>
<script>
  let shown = 0;
  const $ = (id) => document.getElementById(id);
  function setState(kind, text) { $("dot").className = kind; $("state").textContent = text; }
  function render(s) {
    $("file").textContent = s.main;
    const r = s.report;
    if (s.compiling) setState("busy", "Compiling...");
    else if (!r) setState("busy", "Starting...");
    else if (r.ok) setState("ok", `Compiled: ${r.pages} page${r.pages === 1 ? "" : "s"}, ${r.engine} via ${r.backend}`);
    else setState("err", (r.message || r.error) + (s.pdf_version ? " (showing the last good PDF)" : ""));
    const list = $("errors");
    list.replaceChildren(...((r && !r.ok && r.diagnostics) || []).map((d) => {
      const item = document.createElement("li");
      item.textContent = `${d.file}:${d.line}: ${d.message}`;
      return item;
    }));
    list.hidden = list.children.length === 0;
    if (s.pdf_version && s.pdf_version !== shown) {
      shown = s.pdf_version;
      $("frame").src = "/preview/pdf?v=" + shown;
      $("frame").hidden = false;
      $("empty").hidden = true;
    }
  }
  async function poll() {
    try {
      render(await (await fetch("/preview/status", { cache: "no-store" })).json());
    } catch {
      setState("err", "TexCompiler is not running");
    }
    setTimeout(poll, 1000);
  }
  poll();
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_change_with_edits_but_not_with_build_output() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("main.tex"), "one").unwrap();
        let output = root.join("main.pdf");
        let before = snapshot(root, &output);
        std::fs::write(root.join("main.pdf"), "%PDF").unwrap();
        std::fs::write(root.join("main.log"), "log").unwrap();
        assert_eq!(snapshot(root, &output), before);
        std::fs::write(root.join("main.tex"), "one more").unwrap();
        assert_ne!(snapshot(root, &output), before);
    }
}
