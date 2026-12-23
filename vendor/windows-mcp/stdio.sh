#!/usr/bin/env bash
# Launch the Windows-side Windows-MCP over stdio from WSL. No network listener.
set -euo pipefail
cd /mnt/c # Windows exes warn when started from a \\wsl$ path
profile="$(wslpath -u "$(/mnt/c/Windows/System32/cmd.exe /c 'echo %USERPROFILE%' </dev/null | tr -d '\r')")"
export ANONYMIZED_TELEMETRY=false
export WSLENV="${WSLENV:+$WSLENV:}ANONYMIZED_TELEMETRY"
exec "$profile/.local/bin/windows-mcp.exe" serve "$@"
