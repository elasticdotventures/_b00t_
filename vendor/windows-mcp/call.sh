#!/usr/bin/env bash
# Minimal MCP client: call.sh <tool> [json-arguments]. Exits non-zero if the call fails.
set -euo pipefail
tool="${1:?usage: call.sh <tool> [json-arguments]}"
args="${2:-}"
[ -n "$args" ] || args='{}'
here="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
err="$(mktemp)"
trap 'rm -f "$err"' EXIT

coproc SERVER { "$here/stdio.sh" 2>"$err"; }
send() { printf '%s\n' "$1" >&"${SERVER[1]}"; }
reply() { # print the response carrying request id $1
  local line
  while IFS= read -r -t 120 line <&"${SERVER[0]}"; do
    case "$line" in *"\"id\":$1,"*) printf '%s\n' "$line"; return 0 ;; esac
  done
  echo "no reply from windows-mcp:" >&2
  cat "$err" >&2
  return 1
}

send '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"b00t-smoke","version":"1"}}}'
reply 1 >/dev/null
send '{"jsonrpc":"2.0","method":"notifications/initialized"}'
send "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$tool\",\"arguments\":$args}}"
out="$(reply 2)"
printf '%s\n' "$out"
case "$out" in *'"isError":false'*) ;; *) exit 1 ;; esac
