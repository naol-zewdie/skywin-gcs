# Build a station release folder and pack it, signed (SE-05).
#
#   .\scripts\build-release.ps1 -Version 1.0.0 [-Key path\to\release.key] [-Out dist-release]
#
# Runs the full test suite and records it as TEST-REPORT.txt; refuses to pack if any test
# fails. The release key comes from -Key or the SKYWIN_RELEASE_KEY environment variable (CI).
# The version must match the workspace version in Cargo.toml.
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Key,
    [string]$Out = "dist-release"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if (Test-Path "$PSScriptRoot\env.ps1") { . "$PSScriptRoot\env.ps1" }

$cargoVersion = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($cargoVersion -ne $Version) { throw "Cargo.toml says $cargoVersion, not ${Version}: bump the workspace version first" }
if (-not (Select-String -Path CHANGELOG.md -Pattern "^## $([regex]::Escape($Version))\b" -Quiet)) { throw "CHANGELOG.md has no '## $Version' section" }

$stage = Join-Path $Out "stage-$Version"
$package = Join-Path $Out "skywin-gcs-$Version"
foreach ($d in @($stage, $package)) { if (Test-Path $d) { Remove-Item -Recurse -Force $d } }
New-Item -ItemType Directory -Force "$stage\bin", "$stage\web" | Out-Null

$commit = (git rev-parse HEAD).Trim()
$report = @("Skywin GCS $Version, commit $commit", "Built $((Get-Date).ToUniversalTime().ToString('o'))", "")
function Invoke-Step([string]$Name, [scriptblock]$Run) {
    $script:report += "== $Name"
    $output = & $Run 2>&1 | Out-String
    $script:report += $output
    if ($LASTEXITCODE -ne 0) {
        $script:report | Set-Content -Encoding utf8 (Join-Path $Out "TEST-REPORT-$Version-FAILED.txt")
        throw "$Name failed: see $Out\TEST-REPORT-$Version-FAILED.txt"
    }
}
New-Item -ItemType Directory -Force $Out | Out-Null
Invoke-Step "cargo clippy" { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step "cargo test" { cargo test --workspace }
Push-Location clients
try {
    Invoke-Step "npm ci" { npm ci }
    Invoke-Step "client typecheck" { npm run typecheck }
    Invoke-Step "client tests" { npm test }
    Invoke-Step "client build" { npm run build }
} finally { Pop-Location }
Invoke-Step "release build" { cargo build --release -p skywin-core -p skywin-release }

Copy-Item target\release\skywin-core.exe "$stage\bin\"
Copy-Item -Recurse clients\pilot\dist\* "$stage\web\"
# Default configuration data that ships with the version (tiers, procedures, templates,
# PX4 parameter mappings, maintenance rules). A station's own station.yaml and keys stay put.
New-Item -ItemType Directory -Force "$stage\config-defaults" | Out-Null
foreach ($item in @("tiers.yaml", "maintenance.yaml", "station.yaml", "procedures", "templates", "px4-params", "release-keys")) {
    Copy-Item -Recurse "config\$item" "$stage\config-defaults\"
}
Copy-Item CHANGELOG.md "$stage\"
$report | Set-Content -Encoding utf8 "$stage\TEST-REPORT.txt"

$packArgs = @("pack", "--from", $stage, "--version", $Version, "--commit", $commit, "--out", $package)
if ($Key) { $packArgs += @("--key", $Key) }
& target\release\skywin-release.exe @packArgs
if ($LASTEXITCODE -ne 0) { throw "packing failed" }
Remove-Item -Recurse -Force $stage
Write-Host "Release ready: $package (install with: skywin-core update install $package --by <admin>)"
