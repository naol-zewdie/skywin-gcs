# Simulation demo: builds everything, creates demo accounts, starts the simulated PX4
# aircraft and the core, and serves the pilot station at http://127.0.0.1:8710.
#
# Demo accounts (simulation only, never on a real station): lead (pilot + payload +
# commander), pilot, payload, commander and observer, all with the password "skywin-demo".
#
# -Video adds the payload's video: the simulator streams MPEG-TS with H.264 and KLV to the
# core, which shows it on the Camera and Watch views. A test-pattern clip is made with ffmpeg
# (on PATH, or in SKYWIN_FFMPEG_DIR); ffmpeg is only needed to make the clip.
#
# -Ops connects the station to the operations-server demo (scripts/ops-demo.ps1, which must be
# running): it syncs there and streams its live view to the Live page.
#
# -Trial opens the simulator in its own console for the trial supervisor
# (docs/operator-trial.md), who types faults there: gps off|on, ekf off|on, battery <pct>|auto,
# link 0|1 down|up (0 is the radio, 1 the backup), mute on|off (commands go unanswered), status.
#
# -Maps installs a synthetic offline map of the simulator's area (NF-05): made-up imagery and a
# hill north-east of home, signed with a demo key that only this demo trusts, for maps only.
# Planning over the hill at a low altitude then fails terrain clearance. Never for flying.

param([switch]$Video, [switch]$Ops, [switch]$Trial, [switch]$Maps)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
. "$PSScriptRoot\env.ps1"

$crates = @("-p", "skywin-core", "-p", "skywin-px4sim")
if ($Maps) { $crates += @("-p", "skywin-maps", "-p", "skywin-release") }
cargo build @crates
if ($LASTEXITCODE -ne 0) { exit 1 }
if (-not (Test-Path "clients\pilot\dist\index.html")) {
  npm --prefix clients install --no-audit --no-fund
  npm --prefix clients run build
}

# Adds any missing demo accounts; existing ones are left alone.
"skywin-demo" | & ".\target\debug\skywin-core.exe" users seed-demo

# Two simulated radios: 14550 (primary "radio") and 14551 (backup "starlink").
$simArgs = @("--link", "127.0.0.1:14550", "--link", "127.0.0.1:14551")
$coreArgs = @("serve")
$extra = ""
if ($Video) {
  $clip = "target\demo-video.h264"
  if (-not (Test-Path $clip)) {
    $ffmpeg = if ($env:SKYWIN_FFMPEG_DIR) { Join-Path $env:SKYWIN_FFMPEG_DIR "ffmpeg.exe" } else { "ffmpeg" }
    & $ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=size=1280x720:rate=25:duration=8" `
      -c:v libx264 -profile:v baseline -bf 0 -g 25 -pix_fmt yuv420p -b:v 2M -x264-params aud=1 -f h264 $clip
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg could not make the demo clip" }
  }
  # A video block: level ground at the simulator's home height.
  $extra += @"

video:
  listen: 127.0.0.1:5600
  aircraft: 1
  hfov_deg: 48
  vfov_deg: 27
  terrain: {kind: flat, elevation_m: 2355, sigma_m: 5}
"@
  $simArgs += @("--video", "127.0.0.1:5600", "--video-clip", $clip)
}
if ($Ops) {
  # A sync key for this station from the demo server, made once (git-ignored under target).
  $key = "target\demo-ops.key"
  if (-not (Test-Path $key)) {
    $name = ((Select-String -Path "config\station.yaml" -Pattern '^station_name:\s*(\S+)').Matches[0].Groups[1].Value)
    $k = & ".\target\debug\skywin-server.exe" -c "data-ops-demo\server.yaml" stations add $name
    if ($LASTEXITCODE -ne 0) { throw "could not register the station; is scripts/ops-demo.ps1 running?" }
    # The key is the 64-hex-digit line; the server may log to stdout as well.
    $k = $k | Where-Object { $_ -match '^[0-9a-f]{64}$' } | Select-Object -Last 1
    if (-not $k) { throw "the server printed no sync key" }
    [IO.File]::WriteAllText((Join-Path $root $key), $k)
  }
  $extra += @"

ops_server:
  url: http://127.0.0.1:8720
  key_file: $($key -replace '\\', '/')
"@
}
$mapDir = "target\demo-map"
if ($Maps) {
  # Made once: a demo key, synthetic tiles and elevation, and the signed package.
  if (-not (Test-Path "$mapDir\demo-1.0.0\manifest.json")) {
    Remove-Item -Recurse -Force $mapDir -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force "$mapDir\keys" | Out-Null
    & ".\target\debug\skywin-release.exe" keygen --private "$mapDir\demo-map.key" --public "$mapDir\keys\demo-map.pub"
    if ($LASTEXITCODE -ne 0) { throw "could not make the demo map key" }
    & ".\target\debug\skywin-maps.exe" demo --out "$mapDir\src"
    if ($LASTEXITCODE -ne 0) { throw "could not make the demo map data" }
    & ".\target\debug\skywin-maps.exe" build --tiles "$mapDir\src\tiles" --elevation "$mapDir\src\elevation" --area demo `
      --name "Simulation demo area" --version 1.0.0 --attribution "Synthetic imagery, simulation only" `
      --key "$mapDir\demo-map.key" --out "$mapDir\demo-1.0.0"
    if ($LASTEXITCODE -ne 0) { throw "could not build the demo map" }
  }
  $extra += @"

map_keys_dir: $($mapDir -replace '\\', '/')/keys
"@
}
if ($extra) {
  # The station config plus the blocks above, without a byte order mark (Windows PowerShell's
  # utf8 adds one).
  $cfg = "target\demo-station.yaml"
  [IO.File]::WriteAllText((Join-Path $root $cfg), (Get-Content "config\station.yaml" -Raw) + $extra, (New-Object Text.UTF8Encoding $false))
  $coreArgs = @("--config", $cfg, "serve")
}

if ($Maps) {
  $installed = & ".\target\debug\skywin-core.exe" @($coreArgs[0..1]) maps list
  if (-not ($installed -match "^demo: current 1\.0\.0")) {
    & ".\target\debug\skywin-core.exe" @($coreArgs[0..1]) maps install "$mapDir\demo-1.0.0" --by demo
    if ($LASTEXITCODE -ne 0) { throw "could not install the demo map" }
  }
}
$simWindow = if ($Trial) { "Normal" } else { "Hidden" }
$sim = Start-Process -FilePath ".\target\debug\px4sim.exe" -ArgumentList $simArgs -PassThru -WindowStyle $simWindow
if ($Trial) { Write-Host "Trial: type faults in the px4sim window (gps off, battery 20, link 0 down, mute on, status)." }
try {
  & ".\target\debug\skywin-core.exe" @coreArgs
} finally {
  Stop-Process -Id $sim.Id -ErrorAction SilentlyContinue
}
