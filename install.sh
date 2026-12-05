#!/bin/sh
# Install texcompiler on Linux or macOS from GitHub Releases, verifying its SHA-256.
#   curl -fsSL https://raw.githubusercontent.com/akhil-sajan-mathew/TexCompiler/main/install.sh | sh
# TEXCOMPILER_VERSION pins a release (default: newest); TEXCOMPILER_INSTALL_DIR
# picks the folder (default: ~/.local/bin).
set -eu
repo=akhil-sajan-mathew/TexCompiler
dir=${TEXCOMPILER_INSTALL_DIR:-$HOME/.local/bin}

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  *) echo "error: no texcompiler build for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac

version=${TEXCOMPILER_VERSION:-}
if [ -z "$version" ]; then
  # The newest release, prereleases included (/releases/latest skips them).
  version=$(curl -fsSL "https://api.github.com/repos/$repo/releases?per_page=1" |
    sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
fi
version=${version#v}
[ -n "$version" ] || { echo "error: could not find a release" >&2; exit 1; }
name="texcompiler-$version-$target"
base="https://github.com/$repo/releases/download/v$version"

temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
echo "Downloading texcompiler $version..."
curl -fsSL "$base/$name.tar.gz" -o "$temp/$name.tar.gz"
curl -fsSL "$base/SHA256SUMS" -o "$temp/SHA256SUMS"
expected=$(awk -v file="$name.tar.gz" '$2 == file || $2 == "*" file { print $1; exit }' "$temp/SHA256SUMS")
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$temp/$name.tar.gz" | cut -d ' ' -f 1)
else
  actual=$(shasum -a 256 "$temp/$name.tar.gz" | cut -d ' ' -f 1)
fi
if [ -z "$expected" ] || [ "$actual" != "$expected" ]; then
  echo "error: checksum mismatch for $name.tar.gz; nothing was installed" >&2
  exit 1
fi
tar -xzf "$temp/$name.tar.gz" -C "$temp"
mkdir -p "$dir"
install -m 755 "$temp/$name/texcompiler" "$dir/texcompiler"

echo "Installed $("$dir/texcompiler" --version) to $dir"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Add $dir to your PATH (e.g. in ~/.profile) to run texcompiler from anywhere." ;;
esac
echo "Next: texcompiler doctor --install-tectonic   (one-time TeX setup, then compile any .tex)"
