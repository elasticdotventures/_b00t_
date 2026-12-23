"""Run inside Blender: report which add-ons it sees and which are loaded.

`just winapp doctor` reads the line that starts with `B00T-PROBE `.
Changes no settings.
"""

import json

import addon_utils
import bpy


def modules():
    try:
        return list(addon_utils.modules())
    except Exception:
        # Blender sorts by bl_info name and fails on a malformed one; by then
        # its cache of add-ons is already filled.
        return list(addon_utils.addons_fake_modules.values())


def name_and_version(module):
    name = version = ""
    try:
        info = addon_utils.module_bl_info(module)
        if isinstance(info.get("name"), str):
            name = info["name"]
        version = info.get("version", "")
        if not isinstance(version, str):
            version = ".".join(str(part) for part in version)
    except Exception:
        version = ""
    return name, version


def listener_preferences(name):
    """Where an add-on with a server says it listens; {} when it says nothing."""
    found = {}
    try:
        preferences = bpy.context.preferences.addons[name].preferences
        port = getattr(preferences, "port", None)
        if type(port) is int and 0 <= port <= 65535:
            found["port"] = port
        bind = getattr(preferences, "bind_address", None)
        if isinstance(bind, str):
            found["bind_address"] = bind
        remote = getattr(preferences, "allow_remote_connections", None)
        if isinstance(remote, bool):
            found["allow_remote_connections"] = remote
    except Exception:
        pass  # Not enabled, or no preferences.
    return found


addons = []
for module in modules():
    name, version = name_and_version(module)
    _default, loaded = addon_utils.check(module.__name__)
    addons.append(
        {"module": module.__name__, "name": name, "enabled": loaded, "version": version}
        | listener_preferences(module.__name__)
    )

print("B00T-PROBE " + json.dumps({"addons": addons}), flush=True)
