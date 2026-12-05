//! Structured `file:line: message` errors pulled from TeX and Tectonic logs.
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

const MAX_DIAGNOSTICS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub message: String,
}

/// Errors in log order, deduplicated and capped so clients (and AI agents) get the essentials.
pub fn parse_diagnostics(log: &str) -> Vec<Diagnostic> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        // TeX `-file-line-error` lines, optionally prefixed by Tectonic's `error: `.
        Regex::new(r"(?m)^(?:error: )?(?:\./)?([^\s:][^:\n]*\.[A-Za-z]+):(\d+): (.+?)\r?$")
            .expect("constant diagnostics regex")
    });
    let mut found: Vec<Diagnostic> = Vec::new();
    for capture in pattern.captures_iter(log) {
        let Ok(line) = capture[2].parse::<u32>() else {
            continue;
        };
        let diagnostic = Diagnostic {
            file: capture[1].to_owned(),
            line,
            message: capture[3].trim().to_owned(),
        };
        if !found.contains(&diagnostic) {
            found.push(diagnostic);
            if found.len() == MAX_DIAGNOSTICS {
                break;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tex_and_tectonic_errors_once_each() {
        let log = "This is pdfTeX\n\
                   ./main.tex:12: Undefined control sequence.\n\
                   l.12 \\foo\n\
                   ./main.tex:12: Undefined control sequence.\n\
                   ./chapters/intro.tex:3: LaTeX Error: File `x.sty' not found.\r\n\
                   error: main.tex:7: Missing $ inserted\n\
                   Package hyperref Warning: Token not allowed on input line 5.\n";
        let found = parse_diagnostics(log);
        assert_eq!(
            found,
            vec![
                Diagnostic {
                    file: "main.tex".into(),
                    line: 12,
                    message: "Undefined control sequence.".into()
                },
                Diagnostic {
                    file: "chapters/intro.tex".into(),
                    line: 3,
                    message: "LaTeX Error: File `x.sty' not found.".into()
                },
                Diagnostic {
                    file: "main.tex".into(),
                    line: 7,
                    message: "Missing $ inserted".into()
                },
            ]
        );
    }

    #[test]
    fn caps_the_number_of_diagnostics() {
        let log: String = (1..100)
            .map(|n| format!("./main.tex:{n}: Error {n}\n"))
            .collect();
        assert_eq!(parse_diagnostics(&log).len(), MAX_DIAGNOSTICS);
    }
}
