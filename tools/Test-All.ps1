#Requires -Version 7.0
[CmdletBinding()]
param(
    [switch] $Offline,
    [ValidateRange(1,64)][int] $Jobs = 3
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $root
try {
    $options = @("--locked", "-j", "$Jobs")
    if ($Offline) { $options += "--offline" }
    foreach ($manifest in @("Cargo.toml", "crates/flash-store/Cargo.toml", "crates/flash-sync/Cargo.toml", "crates/flash-windows/Cargo.toml")) {
        Write-Host "Testing $manifest"
        & cargo test --workspace --all-features --manifest-path $manifest @options -- --test-threads=1 --include-ignored
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed for $manifest ($LASTEXITCODE)" }
    }
    Write-Host "All FlashNote suites passed"
} finally {
    Pop-Location
}
