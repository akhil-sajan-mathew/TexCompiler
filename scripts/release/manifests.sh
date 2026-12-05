#!/usr/bin/env bash
# Write Scoop and winget manifests for a release from the Windows archive in DIR.
# Usage: manifests.sh VERSION DIR OWNER/REPO
set -euo pipefail
version=${1:?version} dir=${2:?dir} repo=${3:?owner/repo}
license=$(sed -n 's/^license = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ -z "$license" ]; then
  echo "error: set license in Cargo.toml; package managers require one" >&2
  exit 1
fi
name="texcompiler-$version-x86_64-pc-windows-msvc"
url="https://github.com/$repo/releases/download/v$version/$name.zip"
hash=$(sha256sum "$dir/$name.zip" | cut -d ' ' -f 1)
id="${repo%%/*}.TexCompiler"
description="LaTeX to PDF from the command line, with live preview and an MCP server for AI tools"

# Install straight from the release: scoop install <url of texcompiler.json>
cat > "$dir/texcompiler.json" <<EOF
{
  "version": "$version",
  "description": "$description",
  "homepage": "https://github.com/$repo",
  "license": "$license",
  "url": "$url",
  "hash": "$hash",
  "extract_dir": "$name",
  "bin": "texcompiler.exe"
}
EOF

# For a pull request to microsoft/winget-pkgs (manifests/<letter>/<id path>/<version>/).
winget="$dir/winget"
mkdir -p "$winget"
cat > "$winget/$id.yaml" <<EOF
PackageIdentifier: $id
PackageVersion: $version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.6.0
EOF
cat > "$winget/$id.installer.yaml" <<EOF
PackageIdentifier: $id
PackageVersion: $version
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
  - RelativeFilePath: $name\\texcompiler.exe
    PortableCommandAlias: texcompiler
Installers:
  - Architecture: x64
    InstallerUrl: $url
    InstallerSha256: ${hash^^}
ManifestType: installer
ManifestVersion: 1.6.0
EOF
cat > "$winget/$id.locale.en-US.yaml" <<EOF
PackageIdentifier: $id
PackageVersion: $version
PackageLocale: en-US
Publisher: ${repo%%/*}
PackageName: TexCompiler
PackageUrl: https://github.com/$repo
License: $license
ShortDescription: $description
Commands:
  - texcompiler
ManifestType: defaultLocale
ManifestVersion: 1.6.0
EOF
(cd "$winget" && zip -q "../winget-manifests-$version.zip" ./*.yaml)
rm -rf "$winget"
