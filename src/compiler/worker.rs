use super::{
    Backend, Engine,
    protocol::{self, Request, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Internal executable entry point. Only the trusted supervisor may invoke it:
/// inside the sandbox (`TEXCOMPILER_SANDBOX=1`, cwd `/project`) or as an
/// unsandboxed host worker (`TEXCOMPILER_WORKER_MODE`). This is not an HTTP handler.
///
/// # Errors
/// Returns IO/protocol errors; normal compilation failures are encoded on stdout.
pub fn worker_main() -> Result<(), Box<dyn std::error::Error>> {
    let sandboxed = std::env::var("TEXCOMPILER_SANDBOX").as_deref() == Ok("1")
        && std::env::current_dir()? == Path::new("/project");
    let (backend, output, deadline) = if sandboxed {
        // The sandbox's prlimit and the supervisor's deadline bound the run.
        (Backend::Sandbox, PathBuf::from("/output"), None)
    } else {
        let backend = match std::env::var("TEXCOMPILER_WORKER_MODE").as_deref() {
            Ok("local") => Backend::Local,
            Ok("tectonic") => Backend::Tectonic,
            _ => {
                return Err("worker requires its private sandbox or a supervisor host mode".into());
            }
        };
        let output = PathBuf::from(std::env::var_os("TEXCOMPILER_OUTPUT").ok_or("missing output")?);
        if !output.is_absolute() || !output.is_dir() {
            return Err("output must be an existing absolute directory".into());
        }
        let millis: u64 = std::env::var("TEXCOMPILER_TIMEOUT_MS")?.parse()?;
        (
            backend,
            output,
            Some(Instant::now() + Duration::from_millis(millis)),
        )
    };
    let mut bytes = Vec::new();
    io::stdin()
        .take((protocol::MAX_REQUEST + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > protocol::MAX_REQUEST {
        return Err("request exceeds limit".into());
    }
    let request: Request = serde_json::from_slice(&bytes)?;
    crate::workspace::validate_path(&request.main_file)?;
    if !request.main_file.ends_with(".tex") {
        return Err("main file must be .tex".into());
    }
    let result =
        compile(&request, backend, &output, deadline).unwrap_or_else(|_| Response::Failure {
            log: "native worker could not prepare or validate output".into(),
        });
    serde_json::to_writer(io::stdout().lock(), &result)?;
    Ok(())
}

fn read_bounded(path: &Path, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Ok((bytes, truncated))
}

fn diagnostics(output: &Path, job: &str) -> String {
    let mut log = String::new();
    for path in [
        output.join(format!("{job}.log")),
        output.join(".texcompiler").join("process.log"),
    ] {
        let (bytes, truncated) =
            read_bounded(&path, protocol::MAX_DIAGNOSTICS / 2 - 128).unwrap_or_default();
        log.push_str(&String::from_utf8_lossy(&bytes));
        if truncated {
            log.push_str("\n[diagnostics truncated]\n");
        }
        log.push('\n');
    }
    log.truncate(log.floor_char_boundary(protocol::MAX_DIAGNOSTICS));
    log
}

/// Run a child to completion, killing it at the host-mode deadline.
// shortcut: kills only the direct child; latexmk/wrapper grandchildren can outlive a
// timeout or a cancelled request on the host. Upgrade: Windows Job Objects / Unix process groups.
fn run(command: &mut Command, deadline: Option<Instant>) -> io::Result<bool> {
    let mut child = command.spawn()?;
    let Some(deadline) = deadline else {
        return Ok(child.wait()?.success());
    };
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn compile(
    request: &Request,
    backend: Backend,
    output: &Path,
    deadline: Option<Instant>,
) -> Result<Response, Box<dyn std::error::Error>> {
    let job = super::engine::job_name(&request.main_file);
    let meta = output.join(".texcompiler");
    std::fs::create_dir_all(&meta)?;
    if backend == Backend::Tectonic && request.engine != Engine::XeLatex {
        return Ok(Response::Failure {
            log: "The tectonic backend provides xelatex only. Choose xelatex, or install \
                  TeX Live or MiKTeX for pdflatex and lualatex."
                .into(),
        });
    }
    let Some(executable) = backend.executable(request.engine) else {
        return Ok(Response::Failure {
            log: "requested engine is not installed".into(),
        });
    };
    let version_path = meta.join("version.log");
    let version_file = File::create(&version_path)?;
    let probed = run(
        Command::new(&executable)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(version_file.try_clone()?)
            .stderr(version_file),
        deadline,
    )?;
    if !probed {
        return Ok(Response::Failure {
            log: "engine version probe failed".into(),
        });
    }
    let (version, _) = read_bounded(&version_path, 16 * 1024)?;
    let engine_version = String::from_utf8_lossy(&version)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned();
    // TeX accepts forward slashes everywhere, including Windows drive paths.
    let out = output.to_string_lossy().replace('\\', "/");
    let latexmk = backend.latexmk();
    let (program, args, passes, method) = match (backend, latexmk) {
        (Backend::Tectonic, _) => (
            executable,
            super::engine::tectonic_arguments(&request.main_file, &out),
            1,
            "tectonic",
        ),
        (_, Some(latexmk)) => (
            latexmk,
            request.engine.arguments_in(&request.main_file, true, &out),
            1,
            "latexmk",
        ),
        (_, None) => (
            executable,
            request.engine.arguments_in(&request.main_file, false, &out),
            3,
            "direct-three-pass",
        ),
    };
    for _ in 0..passes {
        let log = File::create(meta.join("process.log"))?;
        let succeeded = run(
            Command::new(&program)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log),
            deadline,
        )?;
        if !succeeded {
            return Ok(Response::Failure {
                log: diagnostics(output, job),
            });
        }
    }
    let (pdf, truncated) = read_bounded(&output.join(format!("{job}.pdf")), protocol::MAX_PDF)?;
    if truncated {
        return Ok(Response::Failure {
            log: "PDF exceeds output limit".into(),
        });
    }
    let document = lopdf::Document::load_mem(&pdf)?;
    let page_count = u32::try_from(document.get_pages().len())?;
    if page_count == 0 {
        return Ok(Response::Failure {
            log: "output PDF has no pages".into(),
        });
    }
    let log = diagnostics(output, job);
    let warnings = final_warnings(output, job);
    // Drop parsed objects before allocating the base64 transport envelope.
    drop(document);
    Ok(Response::Success {
        pdf_base64: STANDARD.encode(pdf),
        page_count,
        engine: request.engine,
        engine_version,
        method: method.into(),
        log,
        warnings,
    })
}

fn final_warnings(output: &Path, job: &str) -> Vec<String> {
    let (bytes, truncated) = read_bounded(
        &output.join(format!("{job}.log")),
        protocol::MAX_DIAGNOSTICS - 64,
    )
    .unwrap_or_default();
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    text.truncate(text.floor_char_boundary(protocol::MAX_DIAGNOSTICS - 64));
    let mut warnings: Vec<String> = text
        .lines()
        .filter(|line| line.contains("Warning:"))
        .map(str::to_owned)
        .collect();
    if truncated {
        warnings.push("Warning: compiler diagnostics truncated".into());
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_warnings_exclude_transient_latexmk_pass_warnings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("document.log"), "Final clean TeX run\n").unwrap();
        std::fs::write(
            dir.path().join("process.log"),
            "LaTeX Warning: Reference undefined on first pass\n",
        )
        .unwrap();
        assert!(final_warnings(dir.path(), "document").is_empty());
        std::fs::write(
            dir.path().join("document.log"),
            "LaTeX Warning: Genuine final warning\n",
        )
        .unwrap();
        assert_eq!(
            final_warnings(dir.path(), "document"),
            vec!["LaTeX Warning: Genuine final warning"]
        );
    }
}
