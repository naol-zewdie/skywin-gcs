# Dot-source in PowerShell: . .\scripts\env.ps1
$env:Path = "$HOME\.cargo\bin;$env:Path"
Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Directory -Filter 'BrechtSanders.WinLibs*' -ErrorAction SilentlyContinue |
  ForEach-Object { $bin = Join-Path $_.FullName 'mingw64\bin'; if (Test-Path $bin) { $env:Path = "$bin;$env:Path" } }
