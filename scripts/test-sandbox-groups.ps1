# Run on native Windows with a normal desktop account. Only disposable test
# fixtures are launched. The full-trust/elevated test is deliberately omitted.
[CmdletBinding()]
param([switch] $RequireUser32)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:OS -ne 'Windows_NT') {
    throw 'Native Windows is required to qualify AppContainer workers.'
}

$toolchain = & rustc -vV
if ($LASTEXITCODE -ne 0) { throw 'The Rust toolchain is unavailable.' }
if ($toolchain -contains 'host: x86_64-pc-windows-msvc') {
    $target = 'x86_64-pc-windows-msvc'
    $compiler = 'cl.exe'
} elseif ($toolchain -contains 'host: x86_64-pc-windows-gnu') {
    $target = 'x86_64-pc-windows-gnu'
    $compiler = 'gcc.exe'
} else {
    throw 'Use a native Windows x64 Rust toolchain.'
}
if ($compiler -eq 'cl.exe' -and -not (Get-Command -Name cl.exe -CommandType Application -ErrorAction SilentlyContinue)) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $vs) {
        throw 'Install Visual Studio C++ x64 build tools to compile the peer fixtures.'
    }
    $devShell = Join-Path $vs 'Common7\Tools\Launch-VsDevShell.ps1'
    & $devShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
}
$null = Get-Command -Name $compiler -CommandType Application
Write-Output ([Environment]::OSVersion.VersionString)
Write-Output $toolchain

function Invoke-StreamingSandboxTest {
    param([string] $Manifest, [string[]] $TestArguments)
    & cargo test --target $target --locked --manifest-path $Manifest @TestArguments
    if ($LASTEXITCODE -ne 0) {
        throw "Sandbox test failed for $Manifest with exit code $LASTEXITCODE"
    }
}

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    Invoke-StreamingSandboxTest 'host/Cargo.toml' @(
        '-p', 'streaming-worker-windows', '--lib', '--', '--include-ignored',
        '--skip', 'full_trust_worker_rechecks_identity_approval_and_cleanup',
        '--skip', 'restricted_user32_initialization',
        '--test-threads=1', '--nocapture'
    )
    Invoke-StreamingSandboxTest 'host/Cargo.toml' @(
        '-p', 'streaming-sandbox', '--features', 'security', '--lib',
        '--test', 'independent_host', '--test', 'isolated_group'
    )
    Invoke-StreamingSandboxTest 'groups/Cargo.toml' @('--test', 'workers')
    Invoke-StreamingSandboxTest 'groups/adapter/Cargo.toml' @('--', '--nocapture')
    Write-Output 'Native Windows sandbox, peer group and library adapter checks passed.'
    if ($RequireUser32) {
        Invoke-StreamingSandboxTest 'host/Cargo.toml' @(
            '-p', 'streaming-worker-windows', '--lib', '--', '--ignored',
            'restricted_user32_initialization', '--nocapture'
        )
    } else {
        Write-Output 'USER32 availability was not tested. Use -RequireUser32 for GUI runtime qualification.'
    }
} finally {
    Pop-Location
}
