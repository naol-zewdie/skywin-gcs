# Source this in Git Bash: puts cargo and the WinLibs MinGW tools (dlltool, gcc) on PATH.
export PATH="$HOME/.cargo/bin:$PATH"
for d in "$HOME"/AppData/Local/Microsoft/WinGet/Packages/BrechtSanders.WinLibs*/mingw64/bin; do
  [ -d "$d" ] && export PATH="$d:$PATH"
done
