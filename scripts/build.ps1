param(
    [switch]$TestOnly,
    [switch]$DebugBuild
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$toolingRoot = 'C:\RustProject\.tooling\ck3-llm'
$portableBin = Join-Path $toolingRoot 'portable\bin'
$rustLld = Join-Path $toolingRoot 'portable\lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe'
$msvcSysroot = Join-Path $toolingRoot 'msvc-tools\sysroot'
$cargoCache = Join-Path $toolingRoot 'cargo-cache'

$usePortable = -not (Get-Command cargo -ErrorAction SilentlyContinue)
$targetArgs = @()

if ($usePortable) {
    if (!(Test-Path -LiteralPath (Join-Path $portableBin 'cargo.exe'))) {
        throw "未找到全局 cargo，也未找到本地便携工具链：$portableBin"
    }
    $env:PATH = "$portableBin;$env:PATH"
    $env:CARGO_HOME = $cargoCache
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $rustLld

    $crtLib = Join-Path $msvcSysroot 'crt\lib\x86_64'
    $umLib = Join-Path $msvcSysroot 'sdk\lib\um\x86_64'
    $ucrtLib = Join-Path $msvcSysroot 'sdk\lib\ucrt\x86_64'
    $env:CARGO_ENCODED_RUSTFLAGS = (@(
        '-C', 'target-feature=+crt-static',
        "-Lnative=$crtLib",
        "-Lnative=$umLib",
        "-Lnative=$ucrtLib"
    ) -join [char]31)
    $targetArgs = @('--target', 'x86_64-pc-windows-msvc', '--offline')
}

Push-Location -LiteralPath $project
try {
    & cargo test @targetArgs
    if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
    if ($TestOnly) { return }

    if ($DebugBuild) {
        & cargo build @targetArgs
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } else {
        & cargo build --release @targetArgs
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }

        $built = if ($usePortable) {
            Join-Path $project 'target\x86_64-pc-windows-msvc\release\CampusWLAN.exe'
        } else {
            Join-Path $project 'target\release\CampusWLAN.exe'
        }
        $distDir = Join-Path $project 'dist'
        New-Item -ItemType Directory -Force -Path $distDir | Out-Null
        $outExe = Join-Path $distDir 'CampusWLAN.exe'
        Copy-Item -LiteralPath $built -Destination $outExe -Force
        Get-Item -LiteralPath $outExe | Select-Object FullName, Length, LastWriteTime
    }
} finally {
    Pop-Location
}
