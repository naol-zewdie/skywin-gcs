# Operations-server demo: a throwaway PostgreSQL from tools/pgsql, skywin-server with the
# operations pages at http://127.0.0.1:8720, and three demo field stations that deliver
# flights, FlightLens verdicts and maintenance through the real sync agent. Flights still without
# a verdict go to FlightLens at http://127.0.0.1:3001 through the server's bridge, when it runs.
#
# Demo account (demo only): ops / skywin-demo. Everything lives in data-ops-demo/ (git-ignored);
# delete that folder to start over. If the script is killed rather than stopped with Ctrl+C, the
# database keeps running; stop it with: tools\pgsql\bin\pg_ctl.exe stop -D data-ops-demo\pg

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
. "$PSScriptRoot\env.ps1"

$pg = if ($env:SKYWIN_PG_BIN) { $env:SKYWIN_PG_BIN } else { Join-Path $root "tools\pgsql\bin" }
if (-not (Test-Path (Join-Path $pg "pg_ctl.exe"))) {
  Write-Error "PostgreSQL not found in $pg. Unpack the portable build into tools\pgsql or set SKYWIN_PG_BIN."
}

cargo build -p skywin-server --bin skywin-server --example seed
if ($LASTEXITCODE -ne 0) { exit 1 }
if (-not (Test-Path "clients\ops\dist\index.html")) {
  npm --prefix clients install --no-audit --no-fund
  npm --prefix clients run build -w ops
}

$demo = Join-Path $root "data-ops-demo"
$cfg = Join-Path $demo "server.yaml"
$port = 55433
$db = "postgres://postgres@127.0.0.1:$port/postgres"
$server = ".\target\debug\skywin-server.exe"
$fresh = -not (Test-Path (Join-Path $demo "pg"))

if ($fresh) {
  New-Item -ItemType Directory -Force $demo | Out-Null
  & "$pg\initdb.exe" -D "$demo\pg" -U postgres -A trust -E UTF8 --no-instructions | Out-Null
  if ($LASTEXITCODE -ne 0) { exit 1 }
  $d = $demo -replace '\\', '/'
  $yaml = @"
listen: 127.0.0.1:8720
database_url: $db
data_dir: $d/server
users_file: $d/users.yaml
maintenance_file: config/maintenance.yaml
web_dir: clients/ops/dist
# FlightLens on this machine (run it separately); without it the logs wait, as in the field.
flightlens:
  url: http://127.0.0.1:3001
  poll_s: 5
"@
  [IO.File]::WriteAllText($cfg, $yaml)  # UTF-8 without a byte-order mark
  "skywin-demo" | & $server -c $cfg users add ops --name "Ops Officer" --role observer
}

# A stopped preview can leave the database running (the finally block below never ran): reuse it.
& "$pg\pg_ctl.exe" status -D "$demo\pg" | Out-Null
if ($LASTEXITCODE -ne 0) {
  # pg_ctl writes the server's output to the log file; never pipe `start` (the server would hold the pipe).
  & "$pg\pg_ctl.exe" start -D "$demo\pg" -l "$demo\pg.log" -o "-p $port" -w -s
  if ($LASTEXITCODE -ne 0) { exit 1 }
}
try {
  $srv = Start-Process -FilePath $server -ArgumentList "-c", $cfg, "serve" -PassThru -NoNewWindow
  $up = $false
  for ($i = 0; $i -lt 50 -and -not $srv.HasExited; $i++) {
    try { Invoke-RestMethod "http://127.0.0.1:8720/api/health" | Out-Null; $up = $true; break } catch { Start-Sleep -Milliseconds 200 }
  }
  if (-not $up) { Write-Error "skywin-server did not start; see the message above." }
  if ($fresh) {
    # A real telemetry log from an earlier simulation session, if there is one.
    $tlog = Get-ChildItem "data\sessions\*\telemetry.tlog" -ErrorAction SilentlyContinue | Sort-Object Length -Descending | Select-Object -First 1
    if ($tlog) { $env:SKYWIN_SEED_TLOG = $tlog.FullName }
    & ".\target\debug\examples\seed.exe" $db "http://127.0.0.1:8720"
  }
  Write-Host "Operations pages: http://127.0.0.1:8720  (ops / skywin-demo)"
  Wait-Process -Id $srv.Id
} finally {
  if ($srv) { Stop-Process -Id $srv.Id -ErrorAction SilentlyContinue }
  & "$pg\pg_ctl.exe" stop -D "$demo\pg" -m fast -s
}
