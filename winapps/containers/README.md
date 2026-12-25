# Container components

Backend services and headless tools for `winapp`, run with rootless Podman. The
apps themselves stay native on Windows.

One folder per component with a `Containerfile`; the folder name is the component.
Images are `localhost/b00t/<component>:current`.

| Component | What it is | Default `VERSION` |
|---|---|---|
| `mcp-for-blender` | stdio MCP server for Blender, plus the Blender add-on it ships | `2.7.0` (PyPI) |
| `kicad-cli` | headless `kicad-cli` from the official KiCad image | `11.0.0-rc1` (image tag) |
| `kicad-mcp` | stdio MCP server for KiCad projects ([kicad-mcp-pro](https://github.com/oaslananka/kicad-mcp-pro), AGPL-3.0) on KiCad `11.0.0-rc1` | `4.38.0` (PyPI) |
| `partreel` | adds a symbol and footprint from [PartReel](https://github.com/mingyo186/partreel) to a KiCad project | a pinned commit |

## Commands

```sh
just winapp build <component> [version]     # build, or update: pulls a newer base image
just winapp mcp <component>                 # MCP server on stdio
just winapp tool <component> -- args…       # no network; your directory is /work
just winapp tool partreel -- search jst ph   # online; project folder only
just winapp tool partreel -- add jst_ph_4pin # into the project's PartReel library
just winapp addon-install <component>       # show how the add-on would be copied
just winapp addon-install <component> --apply
```

- **Update:** run `build` again, with a version to move off the default. To move
  the default, edit `ARG VERSION` in the `Containerfile`.
- **`mcp mcp-for-blender`:** host network. WSL uses mirrored networking, so `127.0.0.1` in the container reaches
  Blender on Windows. Telemetry and the update check are off, safe mode is on.
- **`mcp kicad-mcp`:** no network; only the project folder is visible, at
  `/work`. It is the current directory, or `WINAPP_PROJECT_DIR`, and must hold a
  `*.kicad_pro`. Tools are read-only unless `KICAD_MCP_OPERATING_MODE` is
  `write` (edits), `manufacturing` (adds Gerber and fab exports) or
  `experimental`.
- **KiCad 11:** still a release candidate. It has no `pcbnew` Python module, and
  `kicad-cli` can crash exporting GLB when a board's 3D models are missing (the
  images have none): add `--board-only`.
- **`tool partreel`:** online, so it needs a project folder like `mcp kicad-mcp`.
  `add` writes `PartReel.kicad_sym`, `PartReel.pretty/` and the two library
  tables; no 3D model. Search words go to `mcp.partreel.com`. Parts are
  CC-BY-4.0 and third-party: check the footprint against the datasheet before
  manufacturing.
- **`tool`:** only the current directory is visible, at `/work`; pass paths
  relative to it. Files written there belong to you.
- **`addon-install`:** copies into the add-ons folder of the newest installed
  Blender, replacing an earlier copy (kept as `.bak`). Enable the add-on in
  Blender: Edit > Preferences > Add-ons > "MCP for Blender".

## Adding a component

Add `<name>/Containerfile` with `ARG VERSION=…` and an `ENTRYPOINT`. Run as uid
1000 where the base image allows it, so `tool` can write to `/work`. An MCP
server that works on files adds `mcp-project`, holding the glob of its project
file. Add an empty
`blender-addon` file only if the image has an `install-addon` command that writes
to `BLENDERMCP_ADDONS_DIR`.

## Settings and tests

`WINAPP_PROGRAM_FILES` and `WINAPP_APPDATA` (WSL paths) override where
`addon-install` looks for Blender and its user folder.

`./components.test.sh` checks the Podman commands against a fake `podman`; it
builds and runs nothing.

Image dependencies are not locked.
