//! `serve --project` live preview: routes, Host check, and the watch-compile loop.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::Value;
use std::{path::Path, time::Duration};
use texcompiler::{compiler::Backend, preview};
use tower::ServiceExt;

async fn get(app: &Router, host: &str, path: &str) -> (StatusCode, Vec<u8>) {
    let request = Request::get(path)
        .header("host", host)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (
        status,
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
}

async fn status(app: &Router) -> Value {
    serde_json::from_slice(&get(app, "localhost:8000", "/preview/status").await.1).unwrap()
}

fn write(path: &Path, body: &str) {
    std::fs::write(
        path,
        format!("\\documentclass{{article}}\n\\begin{{document}}\n{body}\n\\end{{document}}\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn serves_the_page_to_localhost_only() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("main.tex"), "Hello");
    let app = preview::router(
        dir.path().join("main.tex"),
        Backend::Tectonic,
        env!("CARGO_BIN_EXE_texcompiler").into(),
    );

    let (code, page) = get(&app, "127.0.0.1:8000", "/preview").await;
    assert_eq!(code, StatusCode::OK);
    assert!(String::from_utf8(page).unwrap().contains("live preview"));
    for host in ["localhost", "[::1]:8000"] {
        assert_eq!(get(&app, host, "/preview/status").await.0, StatusCode::OK);
    }
    for host in ["evil.example:8000", "localhost.evil.example", ""] {
        assert_eq!(
            get(&app, host, "/preview").await.0,
            StatusCode::FORBIDDEN,
            "{host}"
        );
    }
    assert!(
        status(&app).await["main"]
            .as_str()
            .unwrap()
            .ends_with("main.tex")
    );
}

/// Wait until a compile newer than `after` has finished.
async fn compiled_after(app: &Router, after: u64) -> Value {
    for _ in 0..600 {
        let status = status(app).await;
        if status["version"].as_u64().unwrap() > after && status["compiling"] == false {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("no compile finished after version {after}");
}

#[tokio::test]
#[ignore = "requires tectonic (on PATH or installed by `texcompiler doctor --install-tectonic`)"]
async fn recompiles_on_edits_and_keeps_the_last_good_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.tex");
    write(&main, "Hello");
    let app = preview::router(
        main.clone(),
        Backend::Tectonic,
        env!("CARGO_BIN_EXE_texcompiler").into(),
    );

    let first = compiled_after(&app, 0).await;
    assert_eq!(first["report"]["ok"], true, "{first}");
    assert_eq!(first["pdf_version"], first["version"]);
    let (code, pdf) = get(&app, "localhost", "/preview/pdf").await;
    assert_eq!(code, StatusCode::OK);
    assert!(pdf.starts_with(b"%PDF"));

    write(&main, "\\foo");
    let broken = compiled_after(&app, first["version"].as_u64().unwrap()).await;
    assert_eq!(broken["report"]["ok"], false, "{broken}");
    assert_eq!(broken["report"]["diagnostics"][0]["line"], 3, "{broken}");
    assert_eq!(
        broken["pdf_version"], first["version"],
        "last good PDF kept"
    );
    assert_eq!(get(&app, "localhost", "/preview/pdf").await.1, pdf);
}
