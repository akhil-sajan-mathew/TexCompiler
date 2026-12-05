use serde::{Deserialize, Serialize};
use std::str::FromStr;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    PdfLatex,
    XeLatex,
    LuaLatex,
}

#[derive(Debug, Error)]
#[error("unsupported engine; use pdflatex, xelatex or lualatex")]
pub struct UnsupportedEngine;

impl FromStr for Engine {
    type Err = UnsupportedEngine;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pdflatex" => Ok(Self::PdfLatex),
            "xelatex" => Ok(Self::XeLatex),
            "lualatex" => Ok(Self::LuaLatex),
            _ => Err(UnsupportedEngine),
        }
    }
}

impl Engine {
    pub fn executable(self) -> &'static str {
        match self {
            Self::PdfLatex => "/usr/bin/pdflatex",
            Self::XeLatex => "/usr/bin/xelatex",
            Self::LuaLatex => "/usr/bin/lualatex",
        }
    }

    /// Program name looked up on PATH by host backends.
    pub fn command(self) -> &'static str {
        match self {
            Self::PdfLatex => "pdflatex",
            Self::XeLatex => "xelatex",
            Self::LuaLatex => "lualatex",
        }
    }

    /// Fixed compiler arguments for the sandbox's `/output`; callers must pass a validated main path.
    pub fn arguments(self, main: &str, latexmk: bool) -> Vec<String> {
        self.arguments_in(main, latexmk, "/output")
    }

    /// Fixed compiler arguments writing into `output`.
    pub fn arguments_in(self, main: &str, latexmk: bool, output: &str) -> Vec<String> {
        let mut args = Vec::new();
        if latexmk {
            args.push("-norc".into());
            args.push(
                match self {
                    Self::PdfLatex => "-pdf",
                    Self::XeLatex => "-xelatex",
                    Self::LuaLatex => "-lualatex",
                }
                .into(),
            );
        }
        args.extend(
            [
                "-no-shell-escape",
                "-interaction=nonstopmode",
                "-halt-on-error",
                // `file:line: message` errors, parsed into structured diagnostics.
                "-file-line-error",
            ]
            .map(str::to_string),
        );
        args.push(format!("-output-directory={output}"));
        args.push(format!("-jobname={}", job_name(main)));
        args.push(format!("./{main}"));
        args
    }
}

/// Tectonic (XeTeX) arguments; `--untrusted` keeps shell escape and other insecure features off.
pub(crate) fn tectonic_arguments(main: &str, output: &str) -> Vec<String> {
    ["--untrusted", "--keep-logs", "--outdir", output, main]
        .map(str::to_string)
        .to_vec()
}

pub(crate) fn job_name(main: &str) -> &str {
    std::path::Path::new(main)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document")
}
