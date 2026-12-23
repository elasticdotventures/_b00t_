#!/usr/bin/env bash
# Backend for _b00t_/win-admin.just. DRY_RUN=1 prints the PowerShell instead of elevating.
set -euo pipefail
ps=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe

quote() { printf "'%s'" "${1//\'/\'\'}"; }

# Build "& 'cmd' -Param 'value'": parameter names stay bare, everything else is literal.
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
  cd /mnt/c
  appdata="$(/mnt/c/Windows/System32/cmd.exe /c 'echo %LOCALAPPDATA%' </dev/null | tr -d '\r')"
  logdir="$appdata\\b00t\\logs"
  log="$logdir\\admin-$(date +%Y%m%dT%H%M%S).log"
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
  "$ps" -NoProfile -Command "\$ErrorActionPreference='Stop'; \$p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList '-NoProfile','-EncodedCommand','$encoded'; exit \$p.ExitCode" || status=$?
  if [ -f "$(wslpath -u "$log")" ]; then tr -d '\r' <"$(wslpath -u "$log")"; fi
  echo "log: $log"
  return "$status"
}

case "${1:-}" in
  features)
    cd /mnt/c
    "$ps" -NoProfile -Command 'Get-CimInstance Win32_OptionalFeature | Where-Object { $_.Name -in "Containers-DisposableClientVM","Microsoft-Hyper-V-All","Containers","VirtualMachinePlatform" } | ForEach-Object { "{0} = {1}" -f $_.Name, @("?","enabled","disabled","absent","unknown")[$_.InstallState] }' | tr -d '\r'
    ;;
  logged)
    shift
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
    echo "usage: win-admin.sh features|logged|enable-feature" >&2
    exit 2
    ;;
esac
