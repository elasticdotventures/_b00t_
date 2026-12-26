# Windows-MCP on a b00t node

[Windows-MCP](https://github.com/CursorTouch/Windows-MCP) 0.9.1 runs on the Windows host and is
driven from WSL over stdio. No network port is opened.

## Set up

```bash
just windows-mcp install    # needs uv on the Windows side
just windows-mcp health     # server and control policy, never asks for control
just windows-mcp register   # gives Claude Code (user scope) the tools
```

Start a new Claude Code session after registering. `just windows-mcp unregister` removes access.

## First task

> Using windows-mcp, take a snapshot and tell me which windows are open. Don't click or type anything.

Take your hands off the keyboard and mouse. A consent countdown appears first. `USER_CONTROL`
means you were still active.

## Control and safety

- Policy is `strict`: every tool except `ControlStatus` asks on screen.
- An unanswered countdown with no input **grants** control.
- **Ctrl+Alt+Shift+Backspace** takes control back. It does not stop a command already running;
  kill `windows-mcp` for a hard stop.
- The server has the Windows user's full permissions, including PowerShell and files. It is not
  a sandbox.
- Stay on stdio. HTTP mode needs authentication and TLS.
- Telemetry is off only when started through `stdio.sh`.

## Checked and not checked (2026-12-23)

- Checked: handshake, display inventory, control status, a toast accepted by Windows, the
  `strict` policy being active, registration reporting connected.
- Audit of the installed package: it matched the published PyPI wheel; no backdoor found.
  Dependencies are not locked, and dependency source was not reviewed.
- Not checked: a successful gated action under `strict`, live takeover, a real elevated
  `just win-admin` command.
