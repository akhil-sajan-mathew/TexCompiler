//! Drive `texcompiler mcp` like an AI harness: JSON-RPC lines over stdio.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    fn start(root: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_texcompiler"))
            .args(["mcp", "--root"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        };
        let init = client.request(
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},
                   "clientInfo":{"name":"test-harness","version":"0"}}),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "texcompiler",
            "{init}"
        );
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed stdout"
            );
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name":tool,"arguments":arguments}))["result"].clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn lists_tools_and_confines_paths_to_the_root() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.log"), "first\nsecond\nthird\n").unwrap();
    std::fs::write(outer.path().join("secret.log"), "private").unwrap();
    let mut client = Client::start(&root);

    let tools = client.request("tools/list", json!({}));
    let mut names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["compile_latex", "doctor", "read_log", "render_pdf_page"]
    );

    let log = client.call("read_log", json!({"log":"main.log","tail_lines":2}));
    assert_eq!(log["content"][0]["text"], "second\nthird", "{log}");

    let escape = client.call("read_log", json!({"log":"../secret.log"}));
    assert_eq!(escape["isError"], true, "{escape}");
    assert!(
        escape["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("outside the project root"),
        "{escape}"
    );

    let compile = client.call("compile_latex", json!({"path":"../secret.log"}));
    assert_eq!(compile["isError"], true, "{compile}");

    let doctor = client.call("doctor", json!({}));
    assert!(
        doctor["structuredContent"]["backends"].is_array(),
        "{doctor}"
    );
}

#[test]
#[ignore = "requires tectonic (on PATH or installed by `texcompiler doctor --install-tectonic`)"]
fn compiles_and_reports_diagnostics_through_mcp() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("paper")).unwrap();
    std::fs::write(
        root.path().join("paper/main.tex"),
        "\\documentclass{article}\n\\begin{document}\nHello\n\\end{document}\n",
    )
    .unwrap();
    let mut client = Client::start(root.path());

    let ok = client.call(
        "compile_latex",
        json!({"path":"paper/main.tex","backend":"tectonic"}),
    );
    let report = &ok["structuredContent"];
    assert_eq!(report["ok"], true, "{ok}");
    assert_eq!(report["pdf"], "paper/main.pdf");
    assert_eq!(report["pages"], 1);

    std::fs::write(
        root.path().join("paper/main.tex"),
        "\\documentclass{article}\n\\begin{document}\n\\foo\n\\end{document}\n",
    )
    .unwrap();
    let failed = client.call(
        "compile_latex",
        json!({"path":"paper","backend":"tectonic"}),
    );
    assert_eq!(failed["isError"], true, "{failed}");
    let diagnostics = &failed["structuredContent"]["diagnostics"];
    assert_eq!(diagnostics[0]["file"], "main.tex", "{failed}");
    assert_eq!(diagnostics[0]["line"], 3, "{failed}");
}

#[test]
#[ignore = "requires tectonic and pdftoppm (Poppler) or mutool"]
fn renders_a_compiled_page_as_png() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("main.tex"),
        "\\documentclass{article}\n\\begin{document}\nPicture me\n\\end{document}\n",
    )
    .unwrap();
    let mut client = Client::start(root.path());
    let compiled = client.call(
        "compile_latex",
        json!({"path":"main.tex","backend":"tectonic"}),
    );
    assert_eq!(compiled["structuredContent"]["ok"], true, "{compiled}");
    let page = client.call("render_pdf_page", json!({"pdf":"main.pdf","dpi":50}));
    assert_eq!(page["content"][0]["type"], "image", "{page}");
    assert_eq!(page["content"][0]["mimeType"], "image/png");
    // Base64 of the PNG signature.
    assert!(
        page["content"][0]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
    let missing = client.call("render_pdf_page", json!({"pdf":"main.pdf","page":9}));
    assert_eq!(missing["isError"], true, "{missing}");
}
