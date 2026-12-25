param(
    [string]$MediaSdk = $env:WOOBLE_GSTREAMER_SDK,
    [string]$Executable,
    [string]$Velopack,
    [string]$Destination
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
if (-not $Destination) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repo "Cargo.toml") -Raw
    if ($cargoToml -match '(?ms)\[workspace\.package\][^\[]*?^\s*version\s*=\s*"([^"]+)"') {
        $Destination = "dist/Wooble-v$($Matches[1])-win64.zip"
    } else {
        throw "Could not read [workspace.package].version from Cargo.toml"
    }
}
$arguments = @((Join-Path $PSScriptRoot "package-windows.py"))
Push-Location -LiteralPath $repo
try {
    $arguments += @("--destination", $Destination)
    if ($MediaSdk) { $arguments += @("--sdk", $MediaSdk) }
    if ($Executable) { $arguments += @("--executable", $Executable) }
    if ($Velopack) { $arguments += @("--velopack", $Velopack) }
    python @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Windows packaging failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}
