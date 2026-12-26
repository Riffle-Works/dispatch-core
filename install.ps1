# Install dispatch-core from its GitHub release on Windows (x86_64 or arm64)
# into %LOCALAPPDATA%\Programs\dispatch-core, and add that folder to your
# user PATH. No administrator rights needed:
#
#   irm https://raw.githubusercontent.com/Riffle-Works/dispatch-core/main/install.ps1 | iex
#
# The archive's SHA-256 is checked against the release's checksum file before
# anything is installed. Afterwards `dispatch-core update` keeps it current.
#
# Environment:
#   DISPATCH_VERSION          a release tag such as v0.2.0 (default: the latest)
#   DISPATCH_INSTALL_BIN      the full path of the program to write; when set,
#                             PATH is left alone
#   DISPATCH_INSTALL_TARBALL  install this local .zip instead of downloading;
#                             its checksum file must sit beside it as <zip>.sha256

$ErrorActionPreference = 'Stop'
$Repo = 'Riffle-Works/dispatch-core'

# Errors are thrown, never `exit`: run through `iex`, exit would close the
# person's own PowerShell window.
function Fail([string]$Message) { throw "install: $Message" }

function Get-Target {
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
    switch ($arch) {
        'AMD64' { return 'x86_64-pc-windows-msvc' }
        'ARM64' { return 'aarch64-pc-windows-msvc' }
        default { Fail "no build for $arch" }
    }
}

function Install-DispatchCore {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $custom = [bool]$env:DISPATCH_INSTALL_BIN
    $bin = $env:DISPATCH_INSTALL_BIN
    if (-not $custom) {
        $bin = Join-Path $env:LOCALAPPDATA 'Programs\dispatch-core\dispatch-core.exe'
    }
    $work = Join-Path ([IO.Path]::GetTempPath()) ("dispatch-core-install-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    try {
        if ($env:DISPATCH_INSTALL_TARBALL) {
            $archive = $env:DISPATCH_INSTALL_TARBALL
            if (-not (Test-Path -LiteralPath $archive)) { Fail "no archive at $archive" }
            if (-not (Test-Path -LiteralPath "$archive.sha256")) { Fail "no checksum file at $archive.sha256" }
            $sum = Get-Content -LiteralPath "$archive.sha256" -Raw
        } else {
            $tag = $env:DISPATCH_VERSION
            if (-not $tag) {
                $tag = (Invoke-RestMethod -UseBasicParsing "https://api.github.com/repos/$Repo/releases/latest").tag_name
            }
            if (-not $tag) { Fail "found no release of $Repo" }
            $name = "dispatch-core-$tag-$(Get-Target).zip"
            $base = "https://github.com/$Repo/releases/download/$tag"
            Write-Host "Downloading $name"
            $archive = Join-Path $work $name
            Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $archive
            $sum = (Invoke-WebRequest -UseBasicParsing -Uri "$base/$name.sha256").Content
            if ($sum -is [byte[]]) { $sum = [Text.Encoding]::ASCII.GetString($sum) }
        }

        $expected = ($sum.Trim() -split '\s+')[0].ToLower()
        # Hashed and unpacked through .NET: Windows PowerShell started from
        # PowerShell 7 inherits its module path, and then has no Get-FileHash
        # and an Expand-Archive that does not run.
        $archive = (Resolve-Path -LiteralPath $archive).ProviderPath
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($archive)
        try {
            $actual = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLower()
        } finally {
            $stream.Dispose()
            $sha.Dispose()
        }
        if ($actual -ne $expected) {
            Fail "checksum mismatch: got $actual, the release says $expected; nothing installed"
        }

        $unpacked = Join-Path $work 'x'
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $unpacked)
        $found = Get-ChildItem -LiteralPath $unpacked -Recurse -Filter 'dispatch-core.exe' | Select-Object -First 1
        if (-not $found) { Fail 'the archive holds no dispatch-core.exe' }

        $dir = Split-Path -Parent $bin
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        # A running program cannot be overwritten, but it can be moved aside.
        if (Test-Path -LiteralPath $bin) {
            $old = [IO.Path]::ChangeExtension($bin, '.old')
            Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
            Move-Item -LiteralPath $bin -Destination $old -Force
        }
        Copy-Item -LiteralPath $found.FullName -Destination $bin -Force
        $version = & $bin --version
        Write-Host "Installed $version at $bin"

        $onPath = ($env:Path -split ';') -contains $dir
        if ($custom) {
            if (-not $onPath) {
                Write-Host ""
                Write-Host "$dir is not on your PATH. Add it in Settings > Environment Variables."
            }
        } else {
            $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
            if (-not (($userPath -split ';') -contains $dir)) {
                $joined = if ($userPath) { "$userPath;$dir" } else { $dir }
                [Environment]::SetEnvironmentVariable('Path', $joined, 'User')
                Write-Host "Added $dir to your user PATH; open a new terminal to use dispatch-core."
            }
            if (-not $onPath) { $env:Path = "$env:Path;$dir" }
        }
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Install-DispatchCore
