---
name: latex-compile
description: Compile LaTeX documents to PDF and fix their errors with the texcompiler MCP tools. Use when the user asks to build, compile, fix or preview a .tex document, paper, thesis, resume or slides.
---

# Compiling LaTeX with texcompiler

1. Find the main file: the `.tex` file with `\documentclass`, usually `main.tex`.
2. Call `compile_latex` with its path relative to the project root. Leave `engine`
   on auto unless the user asked for one; `fontspec` documents need xelatex or lualatex.
3. If `ok` is false:
   - Fix each entry in `diagnostics` at its `file` and `line` by editing the source
     with your own file tools, then compile again.
   - If `diagnostics` is empty, call `read_log` with the returned `log` path.
   - `error: "unavailable"` means no compiler works for that engine: call `doctor`
     and relay its hints, such as running `texcompiler doctor --install-tectonic`.
   - Stop after three failed rounds on the same error and explain it to the user.
4. When it compiles, call `render_pdf_page` on the returned `pdf` (page 1 first) to
   check layout the user cares about: overflowing lines, figure placement, fonts.
5. Report the PDF path, page count and any `warnings` worth acting on.

Backends other than `sandbox` run TeX unsandboxed: compile only documents the user
trusts, and never enable shell escape.
