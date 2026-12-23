"""Run inside Blender: report which add-ons it sees and which are loaded.

`just winapp doctor` reads the line that starts with `B00T-PROBE `.
Changes nothing.
"""

import json

import addon_utils

addons = []
for module in addon_utils.modules():
    version = addon_utils.module_bl_info(module).get("version", "")
    if not isinstance(version, str):
        version = ".".join(str(part) for part in version)
    _default, loaded = addon_utils.check(module.__name__)
    addons.append({"module": module.__name__, "enabled": loaded, "version": version})

print("B00T-PROBE " + json.dumps({"addons": addons}), flush=True)
