# Elevated Windows setup from WSL: every command raises a UAC prompt and is transcribed.
# Namespaced: just win-admin <recipe>

script := source_directory() / "scripts" / "win-admin.sh"

# Read-only: state of the isolation features (no elevation)
features:
    bash "{{script}}" features

# Run one PowerShell command elevated and logged: just win-admin logged Get-Service vmms
[positional-arguments]
logged +command:
    bash "{{script}}" logged "$@"

# Enable optional features by name (reboot yourself afterwards)
[positional-arguments]
enable-feature +names:
    bash "{{script}}" enable-feature "$@"
