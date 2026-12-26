---
platform defensive coding: autoload init ordering varies by export target. Guard all singleton references with get_node_or_null. Null-check both the node AND any properties accessed via the node. Scene _ready() must never crash — every autoload access must be guarded. Fade/scene transitions must use timer timeouts, not bare tween.await.

---
tscn-manifest-crossref: Cross-reference ext_resource Script references in .tscn files against apk_manifest.txt. Missing .gd files cause silent empty scene loading on Android release builds.

---
autoload-instance-vs-static: Call autoload methods via the node reference not the class name. Theme.primary_button() resolves to GDScriptNativeClass static; t.primary_button() where t = get_node('/root/Theme') resolves to the instance.

---
export-pack-fallback: The godot --export-pack command can crash with core dump. Always check that /tmp/godot.pck was actually generated. Without it the APK uses raw assets from a manifest file which may be incomplete.

---
datum-verification: godot was never at /usr/bin — verify paths before writing datums. Extract binary from builder image; 'just screenshot <scene>' gives deploy-free UX PNGs.

---
export templates tpz prefix: Godot's export_templates.tpz nests every file under a templates/ prefix; the editor's own installer strips it (reads version.txt's directory) so the canonical layout is a flat <version-dir>/ios.zip. A raw unzip -d keeps the prefix and the editor cannot find the templates — extract to a scratch dir and hoist.

---
window_input vs parse_input_event: Window.window_input fires only for DisplayServer/OS-level input, never for Input.parse_input_event. Any per-tap state reset wired to window_input (e.g. a tap-dedup flag) silently starves virtual/test input — reset such state at the node level (_unhandled_input), gated on whether the window layer saw the press.
