//! Where TeX runs: the isolated Linux sandbox, or unsandboxed on the host.
use super::Engine;
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    str::FromStr,
};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// Bubblewrap namespaces + prlimit (Linux). Safe for untrusted documents.
    Sandbox,
    /// Host TeX Live or MiKTeX found on PATH. Trusted documents only.
    Local,
    /// Host Tectonic found on PATH (XeTeX engine). Trusted documents only.
    Tectonic,
}

#[derive(Debug, Error)]
#[error("unsupported backend; use auto, sandbox, local or tectonic")]
pub struct UnsupportedBackend;

impl FromStr for Backend {
    type Err = UnsupportedBackend;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "sandbox" => Ok(Self::Sandbox),
            "local" => Ok(Self::Local),
            "tectonic" => Ok(Self::Tectonic),
            _ => Err(UnsupportedBackend),
        }
    }
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::Local => "local",
            Self::Tectonic => "tectonic",
        }
    }

    pub fn isolated(self) -> bool {
        self == Self::Sandbox
    }

    /// Prefer isolation, then a full host TeX distribution, then Tectonic.
    pub fn detect() -> Option<Self> {
        if sandbox_tools_present() {
            Some(Self::Sandbox)
        } else if !Self::Local.engines().is_empty() {
            Some(Self::Local)
        } else if find_in_path("tectonic").is_some() {
            Some(Self::Tectonic)
        } else {
            None
        }
    }

    /// Engines this backend can run on this machine right now.
    pub fn engines(self) -> Vec<Engine> {
        [Engine::PdfLatex, Engine::XeLatex, Engine::LuaLatex]
            .into_iter()
            .filter(|engine| self.executable(*engine).is_some())
            .collect()
    }

    /// The program that compiles `engine`, if installed.
    pub fn executable(self, engine: Engine) -> Option<PathBuf> {
        match self {
            Self::Sandbox => Some(PathBuf::from(engine.executable())).filter(|path| path.is_file()),
            Self::Local => find_in_path(engine.command()),
            Self::Tectonic if engine == Engine::XeLatex => find_in_path("tectonic"),
            Self::Tectonic => None,
        }
    }

    pub fn latexmk(self) -> Option<PathBuf> {
        match self {
            Self::Sandbox => Some(PathBuf::from("/usr/bin/latexmk")).filter(|path| path.is_file()),
            Self::Local => find_in_path("latexmk"),
            Self::Tectonic => None,
        }
    }
}

pub(crate) fn sandbox_tools_present() -> bool {
    cfg!(target_os = "linux")
        && ["/usr/bin/bwrap", "/usr/bin/prlimit"]
            .iter()
            .all(|path| Path::new(path).is_file())
}

/// Look up an executable on PATH (adds `.exe` on Windows).
pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_only_sandbox_is_isolated() {
        for backend in [Backend::Sandbox, Backend::Local, Backend::Tectonic] {
            assert_eq!(backend.name().parse::<Backend>().unwrap(), backend);
            assert_eq!(backend.isolated(), backend == Backend::Sandbox);
        }
        assert!("auto".parse::<Backend>().is_err());
        assert!("native".parse::<Backend>().is_err());
    }

    #[test]
    fn tectonic_never_offers_pdflatex_or_lualatex() {
        assert!(Backend::Tectonic.executable(Engine::PdfLatex).is_none());
        assert!(Backend::Tectonic.executable(Engine::LuaLatex).is_none());
    }

    #[test]
    fn missing_programs_are_not_found() {
        assert!(find_in_path("texcompiler-definitely-missing-program").is_none());
    }
}
