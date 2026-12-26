#!/usr/bin/env bash
# Backend for _b00t_/win-admin.just. DRY_RUN=1 prints the PowerShell instead of elevating.
set -euo pipefail
ps=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe

usage() { echo "usage: win-admin.sh features|logged <command> [args...]|enable-feature <names...>" >&2; }

# PowerShell also ends a single-quoted string at ‘ ’ ‚ ‛, so each of those is doubled too.
quote() { local s=$1 q; for q in "'" ‘ ’ ‚ ‛; do s=${s//"$q"/"$q$q"}; done; printf "'%s'" "$s"; }

# Build "& 'cmd' -Param 'value'": parameter names stay bare, everything else is literal.
# Limit: Windows PowerShell 5.1 mangles double quotes inside arguments to native programs.
pscommand() {
  local out arg
  out="& $(quote "$1")"
  shift
  for arg in "$@"; do
    if [[ $arg =~ ^-[A-Za-z]+$ ]]; then out+=" $arg"; else out+=" $(quote "$arg")"; fi
  done
  printf '%s' "$out"
}

elevated() { # $1 = PowerShell body
  local appdata logdir log script encoded
  if [ -n "${DRY_RUN:-}" ]; then
    appdata='%LOCALAPPDATA%' # a placeholder, so a dry run needs no Windows
  else
    cd /mnt/c
    appdata="$(/mnt/c/Windows/System32/cmd.exe /c 'echo %LOCALAPPDATA%' </dev/null | tr -d '\r')"
  fi
  logdir="$appdata\\b00t\\logs"
  log="$logdir\\admin-$(date +%Y%m%dT%H%M%S)-$$.log"
  script="\$ErrorActionPreference='Stop'; \$code=0
New-Item -ItemType Directory -Force $(quote "$logdir") | Out-Null
Start-Transcript -Path $(quote "$log") | Out-Null
try { Write-Output $(quote "> $1"); \$global:LASTEXITCODE=0; $1 | Out-String -Stream | Write-Output
  if (\$LASTEXITCODE) { Write-Output \"ERROR: exit code \$LASTEXITCODE\"; \$code=\$LASTEXITCODE } }
catch { Write-Output \"ERROR: \$_\"; \$code=1 }
Stop-Transcript | Out-Null
exit \$code"
  if [ -n "${DRY_RUN:-}" ]; then printf '%s\n' "$script"; return; fi
  encoded="$(printf '%s' "$script" | iconv -f utf-8 -t utf-16le | base64 -w0)"
  local status=0
  # WSL keeps only the low 8 bits of an exit code: 256 must not read as success.
  "$ps" -NoProfile -Command "\$ErrorActionPreference='Stop'; \$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList '-NoProfile','-EncodedCommand','$encoded'; \$c=\$p.ExitCode; if (\$c -and -not (\$c -band 255)) {\$c=1}; exit \$c" || status=$?
  # No transcript (the UAC prompt was declined, say) means no "log:" line.
  local transcript
  transcript="$(wslpath -u "$log")"
  if [ -f "$transcript" ]; then
    tr -d '\r' <"$transcript"
    echo "log: $log"
  fi
  return "$status"
}

case "${1:-}" in
  features)
    cd /mnt/c
    "$ps" -NoProfile -Command 'Get-CimInstance Win32_OptionalFeature | Where-Object { $_.Name -in "Containers-DisposableClientVM","Microsoft-Hyper-V-All","Containers","VirtualMachinePlatform" } | ForEach-Object { "{0} = {1}" -f $_.Name, @("?","enabled","disabled","absent","unknown")[$_.InstallState] }' | tr -d '\r'
    ;;
  logged)
    shift
    [ $# -gt 0 ] || { usage; exit 2; }
    elevated "$(pscommand "$@")"
    ;;
  enable-feature)
    shift
    body=""
    for name in "$@"; do
      [[ $name =~ ^[A-Za-z0-9.-]+$ ]] || { echo "bad feature name: $name" >&2; exit 2; }
      body+="$(pscommand Enable-WindowsOptionalFeature -Online -All -NoRestart -FeatureName "$name"); "
    done
    elevated "${body%; }"
    ;;
  *)
    usage
    exit 2
    ;;
esac
