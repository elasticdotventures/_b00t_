# Windows Chrome with CDP, driven from WSL2

Verified on WSL 3.0.5 with `networkingMode=mirrored`, Chrome 158 (2026-12-08).
In mirrored mode Windows `127.0.0.1` is reachable from WSL as `127.0.0.1`; no host IP,
portproxy or firewall rule is needed. Check with `wslinfo --networking-mode`.

## Start, check, stop

```bash
PS=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe
PORT=9333
cd /mnt/c   # powershell.exe complains about a \\wsl$ working directory

# 1. the port must be free on Windows
"$PS" -NoProfile -Command "netstat -ano | Select-String ':$PORT .*LISTENING'"

# 2. start with a throwaway profile (add ,'--headless=new' for no window)
"$PS" -NoProfile -Command "Start-Process \"\$env:ProgramFiles\Google\Chrome\Application\chrome.exe\" -ArgumentList '--remote-debugging-port=$PORT',\"--user-data-dir=\$env:LOCALAPPDATA\b00t-cdp-$PORT\",'--no-first-run','--no-default-browser-check','about:blank'"

# 3. reach it from WSL
curl -fs http://127.0.0.1:$PORT/json/version

# 4. stop only this instance
"$PS" -NoProfile -Command "Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object { \$_.CommandLine -like '*b00t-cdp-$PORT*' } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force -ErrorAction SilentlyContinue }"
```

## Traps

- `--remote-debugging-port` is ignored on the default profile. Always pass a separate
  `--user-data-dir`.
- Port 9222 may already be held by the person's everyday Chrome (the `chrome://inspect`
  remote-debugging toggle). It listens but answers `404` on `/json/version`. That is their
  logged-in browser: do not attach to it or kill it, pick another port.
- Never `taskkill /IM chrome.exe`; match on the profile directory.
