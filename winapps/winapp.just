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

# Changes no app or add-on settings; starts Blender in the background with your add-ons.
# Diagnose an app and its add-ons: just winapp doctor blender
[no-cd]
[positional-arguments]
doctor app:
    @cargo run -q --manifest-path "{{manifest}}" -p b00t-cli --bin b00t-cli -- winapp --dir "{{source_directory()}}" doctor "$@"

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

# Podman components (containers/README.md): just winapp build kicad-cli [version]
[no-cd]
[positional-arguments]
build +args:
    @"{{source_directory()}}/containers/components.sh" build "$@"

# Serve a component's MCP server on stdio: just winapp mcp mcp-for-blender
[no-cd]
[positional-arguments]
mcp component:
    @"{{source_directory()}}/containers/components.sh" mcp "$@"

# Run a headless tool on this directory: just winapp tool kicad-cli -- version
[no-cd]
[positional-arguments]
tool +args:
    @"{{source_directory()}}/containers/components.sh" tool "$@"

# Show how the Blender add-on would be copied; `--apply` does it
[no-cd]
[positional-arguments]
addon-install +args:
    @"{{source_directory()}}/containers/components.sh" addon-install "$@"
