//! Unsandboxed host backends (any OS). Ignored tests need the named tool on PATH.
use std::{collections::BTreeMap, path::PathBuf};
use texcompiler::{
    compiler::{Backend, Engine, NativeCompiler, NativeError, parse_diagnostics},
    workspace::Project,
};

fn compiler(backend: Backend) -> NativeCompiler {
    NativeCompiler::with_backend(PathBuf::from(env!("CARGO_BIN_EXE_texcompiler")), backend)
}

fn project(source: &str) -> Project {
    Project::new(
        BTreeMap::from([("main.tex".into(), source.as_bytes().to_vec())]),
        "main.tex".into(),
    )
    .unwrap()
}

const HELLO: &str = r"\documentclass{article}\begin{document}Hello\end{document}";
const BROKEN: &str = "\\documentclass{article}\n\\begin{document}\n\\foo\n\\end{document}\n";

#[tokio::test]
async fn tectonic_backend_refuses_engines_it_cannot_run() {
    let error = compiler(Backend::Tectonic)
        .compile(project(HELLO), Engine::PdfLatex)
        .await
        .unwrap_err();
    let NativeError::Compilation(log) = error else {
        panic!("expected a compilation failure, got {error}");
    };
    assert!(log.contains("xelatex only"), "{log}");
}

async fn compiles_and_reports_errors(backend: Backend, engine: Engine, method: &str) {
    let compiler = compiler(backend);
    let output = compiler.compile(project(HELLO), engine).await.unwrap();
    assert!(output.pdf.starts_with(b"%PDF-"));
    assert_eq!(output.page_count, 1);
    assert_eq!(output.method, method);
    let error = compiler.compile(project(BROKEN), engine).await.unwrap_err();
    let NativeError::Compilation(log) = error else {
        panic!("expected a compilation failure, got {error}");
    };
    let diagnostics = parse_diagnostics(&log);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.file == "main.tex" && d.line == 3),
        "{diagnostics:?}\n{log}"
    );
}

#[tokio::test]
#[ignore = "requires tectonic on PATH; first run downloads its package bundle"]
async fn tectonic_backend_compiles_and_reports_file_line_errors() {
    compiles_and_reports_errors(Backend::Tectonic, Engine::XeLatex, "tectonic").await;
}

#[tokio::test]
#[ignore = "requires pdflatex and latexmk (TeX Live or MiKTeX) on PATH"]
async fn local_backend_compiles_and_reports_file_line_errors() {
    compiles_and_reports_errors(Backend::Local, Engine::PdfLatex, "latexmk").await;
}

#[tokio::test]
#[ignore = "requires tectonic on PATH; first run downloads its package bundle"]
async fn tectonic_backend_timeout_returns_promptly() {
    // An endless macro expansion: only the deadline (and the process-tree kill) stops it.
    let started = std::time::Instant::now();
    let error = compiler(Backend::Tectonic)
        .with_timeout(std::time::Duration::from_secs(5))
        .compile(
            project(r"\documentclass{article}\begin{document}\def\x{\x}\x\end{document}"),
            Engine::XeLatex,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, NativeError::Timeout), "{error}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}
