# Simulation demo: builds everything, creates demo accounts, starts the simulated PX4
# aircraft and the core, and serves the pilot station at http://127.0.0.1:8710.
#
# Demo accounts (simulation only, never on a real station): lead (pilot + payload +
# commander), pilot, payload, commander and observer, all with the password "skywin-demo".

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
. "$PSScriptRoot\env.ps1"

cargo build -p skywin-core -p skywin-px4sim
if ($LASTEXITCODE -ne 0) { exit 1 }
if (-not (Test-Path "clients\pilot\dist\index.html")) {
  npm --prefix clients install --no-audit --no-fund
  npm --prefix clients run build
}

# Adds any missing demo accounts; existing ones are left alone.
"skywin-demo" | & ".\target\debug\skywin-core.exe" users seed-demo

# Two simulated radios: 14550 (primary "radio") and 14551 (backup "starlink").
$sim = Start-Process -FilePath ".\target\debug\px4sim.exe" -ArgumentList "--link", "127.0.0.1:14550", "--link", "127.0.0.1:14551" -PassThru -WindowStyle Hidden
try {
  & ".\target\debug\skywin-core.exe" serve
} finally {
  Stop-Process -Id $sim.Id -ErrorAction SilentlyContinue
}
