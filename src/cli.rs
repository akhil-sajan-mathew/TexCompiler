//! `texcompiler compile` and `texcompiler doctor`: the command line for people and AI agents.
use crate::{
    compiler::{
        Backend, Diagnostic, Engine, NativeCompiler, NativeError, detect_engine, managed_bin_dir,
        parse_diagnostics,
    },
    workspace::{Project, validate_path},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

/// Process exit codes, stable for scripts and agents.
pub const EXIT_OK: u8 = 0;
/// The document failed to compile (or timed out).
pub const EXIT_DOCUMENT: u8 = 1;
/// Bad arguments or an unreadable/invalid project.
pub const EXIT_USAGE: u8 = 2;
/// No usable backend/engine, or the compiler itself could not run.
pub const EXIT_UNAVAILABLE: u8 = 3;

#[derive(Debug, clap::Args)]
pub struct CompileArgs {
    /// The main .tex file, or a folder containing main.tex. Its folder is the project.
    pub input: PathBuf,
    /// pdflatex, xelatex, lualatex or auto (detected from the source).
    #[arg(long, default_value = "auto")]
    pub engine: String,
    /// sandbox, local, tectonic or auto.
    #[arg(long, default_value = "auto")]
    pub backend: String,
    /// Where to write the PDF [default: <main>.pdf beside the main file]. The log goes beside it.
    #[arg(long, short)]
    pub out: Option<PathBuf>,
    /// Print one JSON object on stdout instead of human-readable text.
    #[arg(long)]
    pub json: bool,
    /// Wall-clock limit in seconds (max 600). A first Tectonic run downloads packages.
    #[arg(long, default_value_t = 300)]
    pub timeout: u64,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct CompileReport {
    pub(crate) ok: bool,
    /// Machine-readable failure kind: invalid_input, unavailable, compilation_failed, timeout.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    pdf: Option<PathBuf>,
    log: Option<PathBuf>,
    pages: u32,
    engine: Option<Engine>,
    backend: Option<Backend>,
    isolated: Option<bool>,
    method: Option<String>,
    diagnostics: Vec<Diagnostic>,
    warnings: Vec<String>,
}

impl CompileReport {
    fn failure(error: &'static str, message: impl Into<String>) -> Self {
        Self {
            error: Some(error),
            message: Some(message.into()),
            ..Self::default()
        }
    }
}

/// Run `texcompiler compile`, print the result, and return the exit code.
pub async fn compile(args: CompileArgs, worker: PathBuf) -> u8 {
    let json = args.json;
    let (code, report) = run_compile(args, worker).await;
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).expect("report serializes")
        );
    } else {
        print_human(&report);
    }
    code
}

fn print_human(report: &CompileReport) {
    if report.ok {
        println!(
            "Wrote {} ({} page{}, {} via {})",
            report.pdf.as_deref().unwrap_or(Path::new("?")).display(),
            report.pages,
            if report.pages == 1 { "" } else { "s" },
            report.engine.map_or("?", Engine::command),
            report.backend.map_or("?", Backend::name),
        );
        return;
    }
    for d in &report.diagnostics {
        eprintln!("{}:{}: {}", d.file, d.line, d.message);
    }
    if let Some(message) = &report.message {
        eprintln!("error: {message}");
    }
    if let Some(log) = &report.log {
        eprintln!("Full log: {}", log.display());
    }
}

pub(crate) async fn run_compile(args: CompileArgs, worker: PathBuf) -> (u8, CompileReport) {
    let (root, main) = match resolve_input(&args.input) {
        Ok(found) => found,
        Err(message) => return (EXIT_USAGE, CompileReport::failure("invalid_input", message)),
    };
    let job = crate::compiler::job_name(&main).to_owned();
    let pdf_path = args.out.unwrap_or_else(|| root.join(format!("{job}.pdf")));
    let log_path = pdf_path.with_extension("log");
    let backend = match args.backend.as_str() {
        "auto" => Backend::detect(),
        name => match name.parse::<Backend>() {
            Ok(backend) => Some(backend),
            Err(error) => {
                return (
                    EXIT_USAGE,
                    CompileReport::failure("invalid_input", error.to_string()),
                );
            }
        },
    };
    let Some(backend) = backend else {
        return (
            EXIT_UNAVAILABLE,
            CompileReport::failure(
                "unavailable",
                "no sandbox, TeX distribution or Tectonic found; run `texcompiler doctor`",
            ),
        );
    };
    let (project, source, mut warnings) = match load_project(&root, &main, &pdf_path) {
        Ok(loaded) => loaded,
        Err(message) => return (EXIT_USAGE, CompileReport::failure("invalid_input", message)),
    };
    let engine = match args.engine.as_str() {
        "auto" => detect_engine(
            &source,
            backend.default_engine().unwrap_or(Engine::PdfLatex),
        ),
        name => match name.parse::<Engine>() {
            Ok(engine) => engine,
            Err(error) => {
                return (
                    EXIT_USAGE,
                    CompileReport::failure("invalid_input", error.to_string()),
                );
            }
        },
    };
    let mut report = CompileReport {
        engine: Some(engine),
        backend: Some(backend),
        isolated: Some(backend.isolated()),
        ..CompileReport::default()
    };
    let available = backend.engines();
    if !available.contains(&engine) {
        let names: Vec<_> = available.iter().map(|e| e.command()).collect();
        report.error = Some("unavailable");
        report.message = Some(format!(
            "{} is not available on the {} backend (available: {}); run `texcompiler doctor`",
            engine.command(),
            backend.name(),
            if names.is_empty() {
                "none".into()
            } else {
                names.join(", ")
            }
        ));
        return (EXIT_UNAVAILABLE, report);
    }
    let compiler = NativeCompiler::with_backend(worker, backend)
        .with_timeout(Duration::from_secs(args.timeout.max(1)));
    match compiler.compile(project, engine).await {
        Ok(output) => {
            if let Err(error) = fs::write(&pdf_path, &output.pdf) {
                report.error = Some("invalid_input");
                report.message = Some(format!("cannot write {}: {error}", pdf_path.display()));
                return (EXIT_USAGE, report);
            }
            report.log = fs::write(&log_path, &output.log).ok().map(|()| log_path);
            report.ok = true;
            report.pdf = Some(pdf_path);
            report.pages = output.page_count;
            report.method = Some(output.method);
            warnings.extend(output.warnings);
            report.warnings = warnings;
            (EXIT_OK, report)
        }
        Err(NativeError::Compilation(log)) => {
            report.diagnostics = parse_diagnostics(&log);
            report.log = fs::write(&log_path, &log).ok().map(|()| log_path);
            report.error = Some("compilation_failed");
            report.message = Some(if report.diagnostics.is_empty() {
                log.lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("compilation failed")
                    .trim()
                    .to_owned()
            } else {
                format!("{} error(s)", report.diagnostics.len())
            });
            report.warnings = warnings;
            (EXIT_DOCUMENT, report)
        }
        Err(NativeError::Timeout) => {
            report.error = Some("timeout");
            report.message = Some(format!(
                "compilation exceeded {} s; raise --timeout",
                args.timeout
            ));
            (EXIT_DOCUMENT, report)
        }
        Err(error) => {
            report.error = Some("unavailable");
            report.message = Some(error.to_string());
            (EXIT_UNAVAILABLE, report)
        }
    }
}

/// A `.tex` file is the main file of its folder; a folder must contain `main.tex`.
pub fn resolve_input(input: &Path) -> Result<(PathBuf, String), String> {
    let input = input
        .canonicalize()
        .map_err(|error| format!("cannot open {}: {error}", input.display()))?;
    let input = without_verbatim_prefix(input);
    if input.is_dir() {
        if input.join("main.tex").is_file() {
            return Ok((input, "main.tex".into()));
        }
        return Err(format!(
            "{} has no main.tex; pass the main .tex file instead",
            input.display()
        ));
    }
    let name = input
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".tex"))
        .ok_or_else(|| format!("{} is not a .tex file", input.display()))?
        .to_owned();
    let root = input
        .parent()
        .ok_or("input has no parent folder")?
        .to_owned();
    Ok((root, name))
}

/// Windows canonical paths start with `\\?\`; drop it for local drives so paths read normally.
pub(crate) fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

/// TeX build output that never needs to be sent to the compiler.
fn is_build_output(name: &str) -> bool {
    [
        ".aux",
        ".log",
        ".fls",
        ".fdb_latexmk",
        ".xdv",
        ".blg",
        ".synctex.gz",
    ]
    .iter()
    .any(|suffix| name.ends_with(suffix))
}

pub(crate) type ProjectFiles = (Vec<(String, PathBuf)>, Vec<String>);

/// The files a compile sends: regular files only, skipping hidden entries, links, build
/// output and the PDF being written. Returns (project-relative path, path) pairs and warnings.
pub(crate) fn project_files(root: &Path, output: &Path) -> Result<ProjectFiles, String> {
    let output = output.canonicalize().ok();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|error| format!("cannot read {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                warnings.push(format!("skipped non-UTF-8 name in {}", dir.display()));
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{relative}/")));
                continue;
            }
            // Links and special files are never followed, matching the ZIP rules.
            if !kind.is_file()
                || is_build_output(&name)
                || (name.ends_with(".pdf")
                    && output.is_some()
                    && entry.path().canonicalize().ok() == output)
            {
                continue;
            }
            if validate_path(&relative).is_err() {
                warnings.push(format!(
                    "skipped {relative}: unsupported characters in path"
                ));
                continue;
            }
            files.push((relative, entry.path()));
        }
    }
    Ok((files, warnings))
}

/// Read the project folder (see [`project_files`]). Returns the project, main source and warnings.
fn load_project(
    root: &Path,
    main: &str,
    output: &Path,
) -> Result<(Project, String, Vec<String>), String> {
    let (paths, warnings) = project_files(root, output)?;
    let mut files = BTreeMap::new();
    for (relative, path) in paths {
        let bytes = fs::read(&path).map_err(|error| format!("cannot read {relative}: {error}"))?;
        files.insert(relative, bytes);
    }
    let source = files
        .get(main)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .ok_or_else(|| format!("{main} could not be read"))?;
    let project = Project::new(files, main.to_owned()).map_err(|error| {
        format!(
            "{error} (projects are limited to {} files and {} MiB; hidden folders and TeX build output are skipped)",
            crate::workspace::MAX_FILES,
            crate::workspace::MAX_INPUT_BYTES / 1024 / 1024
        )
    })?;
    Ok((project, source, warnings))
}

#[derive(Debug, Serialize)]
struct BackendStatus {
    name: Backend,
    available: bool,
    isolated: bool,
    engines: Vec<Engine>,
    latexmk: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub(crate) struct DoctorReport {
    platform: String,
    /// What `auto` picks right now.
    auto_backend: Option<Backend>,
    backends: Vec<BackendStatus>,
    managed_bin_dir: Option<PathBuf>,
    hints: Vec<String>,
}

pub(crate) fn doctor_report() -> DoctorReport {
    let backends: Vec<_> = [Backend::Sandbox, Backend::Local, Backend::Tectonic]
        .into_iter()
        .map(|backend| {
            let engines = backend.engines();
            BackendStatus {
                name: backend,
                available: !engines.is_empty()
                    && (backend != Backend::Sandbox || crate::compiler::sandbox_tools_present()),
                isolated: backend.isolated(),
                engines,
                latexmk: backend.latexmk(),
            }
        })
        .collect();
    let mut hints = Vec::new();
    let status = |b: Backend| backends.iter().find(|s| s.name == b).expect("all listed");
    if !status(Backend::Tectonic).available {
        hints.push(
            "Run `texcompiler doctor --install-tectonic` for a zero-setup XeLaTeX engine.".into(),
        );
    }
    if !status(Backend::Local).available {
        hints.push(if cfg!(windows) {
            "For pdfLaTeX/LuaLaTeX install MiKTeX (https://miktex.org) or TeX Live (https://tug.org/texlive).".into()
        } else if cfg!(target_os = "macos") {
            "For pdfLaTeX/LuaLaTeX install MacTeX (https://tug.org/mactex) or BasicTeX.".into()
        } else {
            "For pdfLaTeX/LuaLaTeX install TeX Live from your package manager (see README).".into()
        });
    } else if status(Backend::Local).latexmk.is_none() {
        hints.push(
            "latexmk not found: the local backend runs three direct passes without bibliography tools."
                .into(),
        );
    }
    let miktex = Backend::Local
        .executable(Engine::PdfLatex)
        .is_some_and(|path| {
            path.to_string_lossy()
                .to_ascii_lowercase()
                .contains("miktex")
        });
    if miktex {
        hints.push(
            "MiKTeX detected: enable automatic package installation in MiKTeX Console, or compiles stop at missing packages. Its latexmk needs Perl."
                .into(),
        );
    }
    if cfg!(target_os = "linux") && !status(Backend::Sandbox).available {
        hints.push("For isolated compiles install Bubblewrap 0.13.1 and prlimit; see docs/INSTALLATION.md.".into());
    }
    DoctorReport {
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        auto_backend: Backend::detect(),
        backends,
        managed_bin_dir: managed_bin_dir(),
        hints,
    }
}

/// Run `texcompiler doctor`, optionally installing Tectonic first.
pub async fn doctor(json: bool, install_tectonic: bool, worker: PathBuf) -> u8 {
    if install_tectonic && let Err(message) = tectonic::install(worker).await {
        eprintln!("error: {message}");
        return EXIT_UNAVAILABLE;
    }
    let report = doctor_report();
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).expect("report serializes")
        );
    } else {
        println!("Platform: {}", report.platform);
        println!(
            "Auto backend: {}",
            report.auto_backend.map_or("none", Backend::name)
        );
        for status in &report.backends {
            let engines: Vec<_> = status.engines.iter().map(|e| e.command()).collect();
            println!(
                "  {:<9} {:<13} {}{}",
                status.name.name(),
                if status.available {
                    "available"
                } else {
                    "not available"
                },
                if engines.is_empty() {
                    "-".into()
                } else {
                    engines.join(", ")
                },
                if status.isolated { "  (isolated)" } else { "" },
            );
        }
        for hint in &report.hints {
            println!("hint: {hint}");
        }
    }
    if report.auto_backend.is_some() {
        EXIT_OK
    } else {
        EXIT_UNAVAILABLE
    }
}

mod tectonic {
    use super::*;

    pub(super) const VERSION: &str = "0.17.0";

    /// Official release assets and their GitHub-published SHA-256 digests.
    pub(super) fn asset() -> Option<(&'static str, &'static str)> {
        Some(match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => (
                "tectonic-0.17.0-x86_64-pc-windows-msvc.zip",
                "f61ce51f0b0ade1015b7de7ef368541c5424e9756ecbd0d7af97d6d48030845f",
            ),
            ("macos", "aarch64") => (
                "tectonic-0.17.0-aarch64-apple-darwin.tar.gz",
                "a3f1cac7c5678f01661a92212f58480ae3b0634115d880dbc59e2953ded45667",
            ),
            ("macos", "x86_64") => (
                "tectonic-0.17.0-x86_64-apple-darwin.tar.gz",
                "7c90ef5b6ddb1eb1937e4337add5237b79338e4b9676459fa91187d24d6cdf80",
            ),
            ("linux", "x86_64") => (
                "tectonic-0.17.0-x86_64-unknown-linux-musl.tar.gz",
                "8533d07f9ccbd7a65824b9e0459041bca34af1eb33daba48f59215593753a3b7",
            ),
            ("linux", "aarch64") => (
                "tectonic-0.17.0-aarch64-unknown-linux-musl.tar.gz",
                "b10954a95404f3ab2328d2fa59a5ebab8e657f893fab096f98be8db7c0c979b8",
            ),
            _ => return None,
        })
    }

    /// System tools, preferring Windows' own copies over anything earlier on PATH.
    fn system_tool(name: &str) -> PathBuf {
        if cfg!(windows)
            && let Some(root) = std::env::var_os("SystemRoot")
        {
            let path = Path::new(&root)
                .join("System32")
                .join(format!("{name}.exe"));
            if path.is_file() {
                return path;
            }
        }
        PathBuf::from(name)
    }

    fn run(command: &mut Command, what: &str) -> Result<(), String> {
        let status = command
            .stdin(Stdio::null())
            .status()
            .map_err(|error| format!("{what}: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{what} failed ({status})"))
        }
    }

    pub(super) fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Download the pinned Tectonic, verify it, install it into the managed folder,
    /// then compile once so its package bundle is cached for later (fast) compiles.
    pub(super) async fn install(worker: PathBuf) -> Result<(), String> {
        let (name, digest) = asset().ok_or_else(|| {
            format!(
                "no pinned Tectonic build for {}-{}; install it from https://tectonic-typesetting.github.io",
                std::env::consts::OS,
                std::env::consts::ARCH
            )
        })?;
        let dir = managed_bin_dir().ok_or("cannot locate a per-user data folder")?;
        let target = dir.join(format!("tectonic{}", std::env::consts::EXE_SUFFIX));
        fs::create_dir_all(&dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let archive = scratch.path().join(name);
        let url = format!(
            "https://github.com/tectonic-typesetting/tectonic/releases/download/tectonic%40{VERSION}/{name}"
        );
        eprintln!("Downloading Tectonic {VERSION} from {url}");
        run(
            Command::new(system_tool("curl"))
                .args(["--fail", "--location", "--silent", "--show-error"])
                .args(["--proto", "=https", "--tlsv1.2", "--output"])
                .arg(&archive)
                .arg(&url),
            "download",
        )?;
        let bytes = fs::read(&archive).map_err(|error| error.to_string())?;
        let actual = sha256_hex(&bytes);
        if actual != digest {
            return Err(format!(
                "checksum mismatch for {name}: expected {digest}, got {actual}; nothing installed"
            ));
        }
        eprintln!("Checksum verified (sha256 {digest})");
        let unpacked = scratch.path().join("unpacked");
        fs::create_dir_all(&unpacked).map_err(|error| error.to_string())?;
        run(
            Command::new(system_tool("tar"))
                .arg("-xf")
                .arg(&archive)
                .arg("-C")
                .arg(&unpacked),
            "unpack",
        )?;
        let binary = unpacked.join(format!("tectonic{}", std::env::consts::EXE_SUFFIX));
        if !binary.is_file() {
            return Err(format!("{name} did not contain a tectonic executable"));
        }
        fs::copy(&binary, &target)
            .map_err(|error| format!("cannot install {}: {error}", target.display()))?;
        eprintln!("Installed {}", target.display());
        if crate::compiler::find_tectonic().as_deref() != Some(target.as_path()) {
            eprintln!("note: another tectonic earlier on PATH will be used instead of this one");
        }
        eprintln!("Downloading TeX packages for a first compile (can take a few minutes)...");
        let project = Project::new(
            BTreeMap::from([(
                "main.tex".into(),
                b"\\documentclass{article}\\begin{document}Ready\\end{document}".to_vec(),
            )]),
            "main.tex".into(),
        )
        .map_err(|error| error.to_string())?;
        NativeCompiler::with_backend(worker, Backend::Tectonic)
            .with_timeout(Duration::from_secs(600))
            .compile(project, Engine::XeLatex)
            .await
            .map_err(|error| {
                format!("Tectonic installed, but the first compile failed: {error}")
            })?;
        eprintln!("Tectonic is ready.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_skip_hidden_entries_build_output_and_the_target_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("main.tex"), "\\input{chapters/one}").unwrap();
        fs::create_dir_all(root.join("chapters")).unwrap();
        fs::write(root.join("chapters/one.tex"), "one").unwrap();
        fs::write(root.join("figure.pdf"), "%PDF-figure").unwrap();
        fs::write(root.join("main.pdf"), "%PDF-old").unwrap();
        fs::write(root.join("main.aux"), "aux").unwrap();
        fs::write(root.join("notes & ideas.txt"), "x").unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "x").unwrap();
        let (project, source, warnings) =
            load_project(root, "main.tex", &root.join("main.pdf")).unwrap();
        assert_eq!(source, "\\input{chapters/one}");
        assert_eq!(project.main_file(), "main.tex");
        assert_eq!(
            project.file_names(),
            ["chapters/one.tex", "figure.pdf", "main.tex"]
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn inputs_resolve_to_a_root_and_main_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("paper.tex"), "x").unwrap();
        let root = without_verbatim_prefix(dir.path().canonicalize().unwrap());
        assert_eq!(
            resolve_input(&dir.path().join("paper.tex")).unwrap(),
            (root.clone(), "paper.tex".into())
        );
        assert!(resolve_input(dir.path()).is_err());
        fs::write(dir.path().join("main.tex"), "x").unwrap();
        assert_eq!(
            resolve_input(dir.path()).unwrap(),
            (root, "main.tex".into())
        );
        assert!(resolve_input(&dir.path().join("missing.tex")).is_err());
    }

    #[test]
    fn verbatim_prefixes_are_dropped_for_drives_only() {
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\C:\work\main.tex")),
            PathBuf::from(r"C:\work\main.tex")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share")),
            PathBuf::from(r"\\?\UNC\server\share")
        );
        assert_eq!(
            without_verbatim_prefix(PathBuf::from("/home/me/main.tex")),
            PathBuf::from("/home/me/main.tex")
        );
    }

    #[test]
    fn sha256_matches_a_known_vector() {
        assert_eq!(
            tectonic::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn the_pinned_asset_matches_the_version() {
        // The current platform's asset (if any) names the pinned version.
        if let Some((name, digest)) = tectonic::asset() {
            assert!(name.contains(tectonic::VERSION));
            assert_eq!(digest.len(), 64);
        }
    }
}
