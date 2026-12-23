#!/usr/bin/env bash
# Runs blender_addons.py in a headless Blender container with no network,
# against made-up add-ons, some of them broken. Nothing on the host changes.
# Needs an image whose entrypoint is Blender; BLENDER_IMAGE names another one.
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
image=${BLENDER_IMAGE:-localhost/b00t/blender-spike:current}

if ! command -v podman >/dev/null || ! podman image exists "$image"; then
    printf 'SKIP  blender probe: no image %s\n' "$image"
    exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
addons=$tmp/scripts/addons
mkdir -p "$addons"

# The upstream add-on installed by hand: module `addon`, with preferences.
cat >"$addons/addon.py" <<'FAKE'
import bpy

bl_info = {"name": "MCP for Blender", "version": (2, 11), "blender": (3, 0, 0), "category": "Interface"}


class Preferences(bpy.types.AddonPreferences):
    bl_idname = __name__
    port: bpy.props.IntProperty(default=9999)
    bind_address: bpy.props.StringProperty(default="0.0.0.0")
    allow_remote_connections: bpy.props.BoolProperty(default=True)


def register():
    bpy.utils.register_class(Preferences)


def unregister():
    bpy.utils.unregister_class(Preferences)
FAKE
stubs='def register(): pass
def unregister(): pass'
printf 'bl_info = "oops"\n%s\n' "$stubs" >"$addons/bad_info.py"
printf 'bl_info = {"name": 7, "version": (1, 0)}\n%s\n' "$stubs" >"$addons/bad_name.py"
printf 'bl_info = {"name": "Bad Version", "version": 3}\n%s\n' "$stubs" >"$addons/bad_version.py"

# default_set, as ticking the box does: preferences exist only for those.
out=$(podman run --rm --network=none \
    -v "$tmp/scripts:/scripts:ro" -v "$here:/probe:ro" \
    -e BLENDER_USER_SCRIPTS=/scripts "$image" \
    -b --python-expr "import addon_utils; addon_utils.enable('addon', default_set=True)" \
    --python /probe/blender_addons.py 2>&1)
json=$(printf '%s\n' "$out" | sed -n 's/^B00T-PROBE //p')

failures=0
check() {
    local name=$1 want=$2
    if [[ $json == *"$want"* ]]; then
        printf 'PASS  %s\n' "$name"
    else
        printf 'FAIL  %s\n      lacks: %s\n' "$name" "$want"
        failures=$((failures + 1))
    fi
}

check reports_name_and_preferences '{"module": "addon", "name": "MCP for Blender", "enabled": true, "version": "2.11", "port": 9999, "bind_address": "0.0.0.0", "allow_remote_connections": true}'
check keeps_a_non_dict_bl_info '{"module": "bad_info", "name": "", "enabled": false, "version": ""}'
check keeps_a_non_string_name '{"module": "bad_name", "name": "", "enabled": false, "version": "1.0"}'
check keeps_a_non_sequence_version '{"module": "bad_version", "name": "Bad Version", "enabled": false, "version": ""}'

if ((failures)); then
    printf '%d failed; Blender said:\n%s\n' "$failures" "$out"
    exit 1
fi
printf 'all passed\n'
