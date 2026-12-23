#!/usr/bin/env bash
# Tests for win-admin.sh. DRY_RUN only: needs no Windows and never elevates.
# Run: bash _b00t_/scripts/win-admin.test.sh
set -uo pipefail
script="$(dirname "${BASH_SOURCE[0]}")/win-admin.sh"
failures=0

check() { # $1 = what, $2 = expected substring, $3 = actual
  if [[ $3 != *"$2"* ]]; then
    printf 'FAIL: %s\n  expected: %s\n  in: %s\n' "$1" "$2" "$3"
    failures=$((failures + 1))
  fi
}

# Every character PowerShell accepts as a single-quote delimiter is doubled.
for locale in C C.UTF-8; do
  for q in "'" ‘ ’ ‚ ‛; do
    out="$(LC_ALL=$locale DRY_RUN=1 bash "$script" logged Write-Output "a$q; X $q-b")"
    check "$locale quote $q" "& 'Write-Output' 'a$q$q; X $q$q-b' |" "$out"
  done
done

out="$(DRY_RUN=1 bash "$script" logged Get-Service -Name vmms)"
check "parameter names stay bare" "& 'Get-Service' -Name 'vmms' |" "$out"
[[ $out =~ admin-[0-9]{8}T[0-9]{6}-[0-9]+\.log ]] ||
  check "transcript name carries the process id" "admin-<time>-<pid>.log" "$out"

out="$(DRY_RUN=1 bash "$script" logged 2>&1)"
status=$?
check "logged without a command exits 2" "2" "$status"
check "logged without a command prints usage" "usage:" "$out"

if ((failures)); then
  echo "$failures failure(s)"
  exit 1
fi
echo ok
