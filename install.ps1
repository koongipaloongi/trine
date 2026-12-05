# Install Trine on Windows from a GitHub release.
#
#   powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/koongipaloongi/trine/main/install.ps1 | iex"
#
# Settings (environment variables):
#   TRINE_VERSION        a release tag such as v1.0.0 (default: the latest release)
#   TRINE_INSTALL        where to install (default: %LOCALAPPDATA%\trine; the program goes in its bin\)
#   TRINE_DOWNLOAD_BASE  where releases live (default: the GitHub releases of koongipaloongi/trine)
#   TRINE_NO_PATH        set to 1 to leave your PATH alone
#
# The archive is checked against the release's SHA256SUMS before anything is installed. The only
# change outside TRINE_INSTALL is adding its bin\ to your user PATH (unless TRINE_NO_PATH=1).

# Everything runs in its own scope: with `irm ... | iex` the script runs inside your session, so
# its settings and functions must not stay behind, and errors `throw` (an `exit` would close
# your window).
& {
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is far slower with the progress bar

function Say($m) { Write-Host "trine-install: $m" }
function Die($m) { throw "trine-install: error: $m" }

$base = if ($env:TRINE_DOWNLOAD_BASE) { $env:TRINE_DOWNLOAD_BASE } else { 'https://github.com/koongipaloongi/trine/releases' }
$version = if ($env:TRINE_VERSION) { $env:TRINE_VERSION } else { 'latest' }
$dest = if ($env:TRINE_INSTALL) { $env:TRINE_INSTALL } else { Join-Path $env:LOCALAPPDATA 'trine' }

# x64 builds also run on Windows on Arm (through emulation)
switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $target = 'x86_64-pc-windows-msvc' }
    'ARM64' { $target = 'x86_64-pc-windows-msvc' }
    default { Die "no prebuilt Trine for $($env:PROCESSOR_ARCHITECTURE) processors: build it from source (see docs/INSTALL.md)" }
}
$archive = "trine-$target.zip"
if ($version -eq 'latest') {
    $url = "$base/latest/download"
} else {
    if (-not $version.StartsWith('v')) { $version = "v$version" }
    $url = "$base/download/$version"
}

[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("trine-install-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    Say "downloading $archive ($version)"
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "$url/$archive" -OutFile (Join-Path $tmp $archive)
        Invoke-WebRequest -UseBasicParsing -Uri "$url/SHA256SUMS" -OutFile (Join-Path $tmp 'SHA256SUMS')
    } catch {
        Die "couldn't download from ${url}: $($_.Exception.Message)"
    }
    $want = $null
    foreach ($line in Get-Content (Join-Path $tmp 'SHA256SUMS')) {
        $parts = $line -split '\s+', 2
        if ($parts.Count -eq 2 -and ($parts[1] -eq $archive -or $parts[1] -eq "*$archive")) { $want = $parts[0].ToLower() }
    }
    if (-not $want) { Die "SHA256SUMS has no line for $archive" }
    $got = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $archive)).Hash.ToLower()
    if ($want -ne $got) { Die "checksum mismatch for $archive (expected $want, got $got): not installing" }
    Say 'checksum ok'

    $x = Join-Path $tmp 'x'
    Expand-Archive -Path (Join-Path $tmp $archive) -DestinationPath $x
    $src = Join-Path $x "trine-$target"
    if (-not (Test-Path (Join-Path $src 'trine.exe'))) { Die "the archive doesn't contain trine-$target\trine.exe" }
    $bin = Join-Path $dest 'bin'
    New-Item -ItemType Directory -Force -Path $bin | Out-Null
    # a running trine.exe can't be overwritten, but it can be renamed out of the way
    $exe = Join-Path $bin 'trine.exe'
    if (Test-Path $exe) {
        $old = "$exe.old"
        Remove-Item -Force $old -ErrorAction SilentlyContinue
        Move-Item -Force $exe $old
    }
    Copy-Item (Join-Path $src 'trine.exe') $exe
    Remove-Item -Force "$exe.old" -ErrorAction SilentlyContinue
    foreach ($f in 'LICENSE-MIT', 'LICENSE-APACHE', 'README.md', 'CHANGELOG.md') {
        $p = Join-Path $src $f
        if (Test-Path $p) { Copy-Item $p (Join-Path $dest $f) -Force }
    }
    $v = & $exe version
    Say "installed $v to $exe"

    if ($env:TRINE_NO_PATH -ne '1') {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $entries = if ($userPath) { $userPath -split ';' } else { @() }
        if ($entries -notcontains $bin) {
            $new = if ($userPath) { "$userPath;$bin" } else { $bin }
            [Environment]::SetEnvironmentVariable('Path', $new, 'User')
            Say "added $bin to your user PATH: open a new terminal to use trine"
        }
    } else {
        Say "TRINE_NO_PATH=1: add $bin to your PATH yourself"
    }
    # Windows PowerShell 5.1 turns a native program's stderr into errors, which 'Stop' would end
    # the script on: `trine toolchain` reports a missing compiler on stderr
    $ErrorActionPreference = 'Continue'
    & $exe toolchain *> $null
    $tc = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    if ($tc -ne 0) {
        Say 'note: no C compiler found. Trine runs programs without one; native builds (trine build) need Clang:'
        Say '    winget install LLVM.LLVM'
    }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
}
