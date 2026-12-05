# Using TexCompiler from AI tools

TexCompiler gives AI coding agents three ways in. All of them run locally.

| Way | Best for | Start |
|---|---|---|
| MCP server | Claude Code, Claude Desktop, Cursor, VS Code, Codex and other MCP clients | `texcompiler mcp` |
| CLI with JSON | Any agent that can run shell commands | `texcompiler compile main.tex --json` |
| HTTP API | Remote or server-side integrations | `texcompiler serve`, see [API.md](API.md) |

First make sure a compiler works on the machine:

```sh
texcompiler doctor
texcompiler doctor --install-tectonic   # zero-setup XeLaTeX, if doctor finds nothing
```

## MCP tools

`texcompiler mcp [--root DIR]` speaks MCP over stdio. Every path a client sends is
resolved inside `--root` (default: the folder the client starts it in). Anything
outside is refused.

| Tool | Input | Result |
|---|---|---|
| `compile_latex` | `path` (main .tex or folder with main.tex), `engine?`, `backend?`, `timeout_seconds?` | The `compile --json` report: `ok`, `pdf`, `log`, `pages`, `engine`, `backend`, `isolated`, `diagnostics[{file,line,message}]`, `warnings`. Failures are tool errors with the same report. |
| `render_pdf_page` | `pdf`, `page?` (1-based), `dpi?` (≤ 200) | A PNG image of the page. Needs `pdftoppm` (Poppler) or `mutool` (MuPDF) on PATH. |
| `read_log` | `log`, `tail_lines?` | The end of a compile log. |
| `doctor` | none | Available backends and engines, with install hints. |

PDFs are written to disk beside the main file and never sent through the model's
context. Up to two compiles run at once; further calls wait their turn.

## Setup snippets

Use the full path to `texcompiler` (`texcompiler.exe` on Windows) if it is not on
PATH. Formats below match each tool's documentation at the time of writing; if a
tool changed its format, follow its docs and keep the same command and arguments.

**Claude Code** (plugin: MCP server plus a skill that teaches the compile-fix loop):

```text
/plugin install texcompiler --marketplace akhil-sajan-mathew/TexCompiler
```

Or the MCP server alone, from your project folder:

```sh
claude mcp add texcompiler -- texcompiler mcp
```

**Claude Desktop** (`claude_desktop_config.json`). It has no project folder, so pass `--root`:

```json
{
  "mcpServers": {
    "texcompiler": {
      "command": "texcompiler",
      "args": ["mcp", "--root", "C:\Users\you\Documents\papers"]
    }
  }
}
```

**Cursor** (`.cursor/mcp.json` in the project):

```json
{ "mcpServers": { "texcompiler": { "command": "texcompiler", "args": ["mcp"] } } }
```

**VS Code** (`.vscode/mcp.json` in the project):

```json
{ "servers": { "texcompiler": { "type": "stdio", "command": "texcompiler", "args": ["mcp"] } } }
```

**Codex** (`~/.codex/config.toml`):

```toml
[mcp_servers.texcompiler]
command = "texcompiler"
args = ["mcp"]
```

## Watch the agent work

Run `texcompiler serve --project <folder>` in a terminal and open
<http://127.0.0.1:8001/preview>. Every edit the agent saves is recompiled and
shown there, with errors listed by file and line. This needs no MCP setup.

## Agents without MCP

Add this to the project's `AGENTS.md` (or your agent's instructions file):

```markdown
## LaTeX
Compile with `texcompiler compile <main.tex> --json`. If `ok` is false, fix each
`diagnostics` entry at its file and line and compile again; read the `log` path if
diagnostics are empty. Exit code 3 means no compiler: run `texcompiler doctor`.
```

## Safety

- The `sandbox` backend (Linux) isolates TeX from the network and your files. The
  `local` and `tectonic` backends do not: TeX runs as you. Reports say
  `"isolated": false` for them. Compile only documents you trust there.
- Shell escape is always off.
- The MCP server never reads or writes outside `--root`, and only reads `.pdf`
  and `.log` files through its tools. Compiling writes `<main>.pdf` and
  `<main>.log` beside the main file.
