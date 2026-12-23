# Windows-MCP (CursorTouch) — installed on the Windows host, driven from WSL over stdio.
# Namespaced: just windows-mcp <recipe>

version := "0.9.1"
dir := source_directory() / "windows-mcp"

# Install the pinned release into its own uv tool environment (Python 3.14) on Windows
install:
    #!/usr/bin/env bash
    set -euo pipefail
    cd /mnt/c
    profile="$(wslpath -u "$(/mnt/c/Windows/System32/cmd.exe /c 'echo %USERPROFILE%' </dev/null | tr -d '\r')")"
    uv="$profile/.local/bin/uv.exe"
    [ -x "$uv" ] || { echo "uv missing on Windows: winget install astral-sh.uv" >&2; exit 1; }
    "$uv" tool install --python 3.14 "windows-mcp=={{version}}"
    mkdir -p "$HOME/.local/bin"
    cp "{{dir}}/stdio.sh" "$HOME/.local/bin/windows-mcp-stdio"
    chmod +x "$HOME/.local/bin/windows-mcp-stdio"

# Read-only check: the server starts and reports its control policy (never asks for control)
health:
    bash "{{dir}}/call.sh" ControlStatus

# Visible proof: toast notification (asks for desktop control; refused while you are typing)
demo:
    bash "{{dir}}/call.sh" Notification '{"title":"b00t","message":"windows-mcp is running on this machine"}'

# Give Claude Code (user scope) control of this desktop
register:
    claude mcp add --scope user windows-mcp -- "$HOME/.local/bin/windows-mcp-stdio"

unregister:
    claude mcp remove --scope user windows-mcp
