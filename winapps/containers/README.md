# Container components

Backend services and headless tools for `winapp`, run with rootless Podman. The
apps themselves stay native on Windows.

One folder per component with a `Containerfile`; the folder name is the component.
Images are `localhost/b00t/<component>:current`.

| Component | What it is | Default `VERSION` |
|---|---|---|
| `mcp-for-blender` | stdio MCP server for Blender, plus the Blender add-on it ships | `2.7.0` (PyPI) |
| `kicad-cli` | headless `kicad-cli` from the official KiCad image | `9.0` (image tag) |

## Commands

```sh
just winapp build <component> [version]     # build, or update: pulls a newer base image
just winapp mcp <component>                 # MCP server on stdio, host network
just winapp tool <component> -- args…       # no network; your directory is /work
just winapp addon-install <component>       # show how the add-on would be copied
just winapp addon-install <component> --apply
```

- **Update:** run `build` again, with a version to move off the default. To move
  the default, edit `ARG VERSION` in the `Containerfile`.
- **`mcp`:** WSL uses mirrored networking, so `127.0.0.1` in the container reaches
  Blender on Windows. Telemetry and the update check are off, safe mode is on.
- **`tool`:** only the current directory is visible, at `/work`; pass paths
  relative to it. Files written there belong to you.
- **`addon-install`:** copies into the add-ons folder of the newest installed
  Blender, replacing an earlier copy (kept as `.bak`). Enable the add-on in
  Blender: Edit > Preferences > Add-ons > "MCP for Blender".

## Adding a component

Add `<name>/Containerfile` with `ARG VERSION=…` and an `ENTRYPOINT`. Run as uid
1000 where the base image allows it, so `tool` can write to `/work`. Add an empty
`blender-addon` file only if the image has an `install-addon` command that writes
to `BLENDERMCP_ADDONS_DIR`.

## Settings and tests

`WINAPP_PROGRAM_FILES` and `WINAPP_APPDATA` (WSL paths) override where
`addon-install` looks for Blender and its user folder.

`./components.test.sh` checks the Podman commands against a fake `podman`; it
builds and runs nothing.

Image dependencies are not locked.
