# Install texcompiler on Windows from GitHub Releases, verifying its SHA-256.
#   irm https://raw.githubusercontent.com/akhil-sajan-mathew/TexCompiler/main/install.ps1 | iex
# Set TEXCOMPILER_VERSION (e.g. 2.0.0-rc.1) to pin a release; the newest one is the default.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 'Tls12'
$repo = 'akhil-sajan-mathew/TexCompiler'
$target = 'x86_64-pc-windows-msvc'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\texcompiler'

$version = $env:TEXCOMPILER_VERSION
if (-not $version) {
    # The newest release, prereleases included (/releases/latest skips them).
    $version = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases?per_page=1")[0].tag_name
}
$version = $version.TrimStart('v')
$name = "texcompiler-$version-$target"
$base = "https://github.com/$repo/releases/download/v$version"

$temp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
New-Item -ItemType Directory $temp | Out-Null
try {
    Write-Host "Downloading texcompiler $version..."
    Invoke-WebRequest "$base/$name.zip" -OutFile "$temp\$name.zip" -UseBasicParsing
    Invoke-WebRequest "$base/SHA256SUMS" -OutFile "$temp\SHA256SUMS" -UseBasicParsing
    $expected = (Get-Content "$temp\SHA256SUMS" | Where-Object { $_ -match "\s\*?$([regex]::Escape("$name.zip"))$" } | Select-Object -First 1) -split '\s+' | Select-Object -First 1
    $actual = (Get-FileHash "$temp\$name.zip" -Algorithm SHA256).Hash
    if (-not $expected -or $actual -ne $expected) {
        throw "checksum mismatch for $name.zip; nothing was installed"
    }
    Expand-Archive "$temp\$name.zip" $temp
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item "$temp\$name\*" $dir -Recurse -Force
} finally {
    Remove-Item $temp -Recurse -Force -ErrorAction SilentlyContinue
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($userPath -split ';') -notcontains $dir) {
    $newPath = if ($userPath) { "$($userPath.TrimEnd(';'));$dir" } else { $dir }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    Write-Host "Added $dir to your PATH; open a new terminal to use it."
}
$env:Path = "$env:Path;$dir"
Write-Host "Installed $(& "$dir\texcompiler.exe" --version)"
Write-Host 'Next: texcompiler doctor --install-tectonic   (one-time TeX setup, then compile any .tex)'
