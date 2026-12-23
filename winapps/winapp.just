# Windows apps described in this directory, driven from WSL: just winapp <recipe>
# Recipes keep the caller's directory, so relative `wsl:` paths resolve from it.

manifest := source_directory() / ".." / "Cargo.toml"

# Every described app and its state
[no-cd]
list:
    @cargo run -q --manifest-path "{{manifest}}" -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" list

# Version check and headless smoke test: just winapp health kicad
[no-cd]
[positional-arguments]
health app:
    @cargo run -q --manifest-path "{{manifest}}" -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" health "$@"

# Show the install command; `--apply` runs it elevated (UAC prompt)
[no-cd]
[positional-arguments]
install +args:
    @cargo run -q --manifest-path "{{manifest}}" -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" install "$@"

# Run an app: just winapp run kicad -- version
[no-cd]
[positional-arguments]
run +args:
    @cargo run -q --manifest-path "{{manifest}}" -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" run "$@"
