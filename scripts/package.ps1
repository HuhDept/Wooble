param(
    [string]$MediaSdk = $env:WOOBLE_GSTREAMER_SDK,
    [string]$Executable,
    [string]$Velopack,
    [string]$Destination = "dist/Wooble-v0.0.4-beta-win64.zip"
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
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
