#!/usr/bin/env bash
# Tests for components.sh and its just recipes. Podman, cmd.exe and wslpath are
# fakes and the Windows folders are temporary: nothing real is run or changed.
set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
script=$here/components.sh
recipes=$here/../winapp.just
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

bin=$tmp/bin
mkdir "$bin"
# Records each call's argv, NUL separated; `image exists` follows FAKE_NO_IMAGE.
cat >"$bin/podman" <<'FAKE'
#!/usr/bin/env bash
if [[ $1 == image && $2 == exists ]]; then
    [[ -z ${FAKE_NO_IMAGE-} ]]
    exit
fi
printf '%s\0' "$@" >>"$FAKE_LOG"
FAKE
cat >"$bin/cmd.exe" <<'FAKE'
#!/usr/bin/env bash
[[ "$*" == "/c echo %APPDATA%" ]] || exit 1
printf 'C:\\Users\\some one\\AppData\\Roaming\r\n'
FAKE
cat >"$bin/wslpath" <<'FAKE'
#!/usr/bin/env bash
[[ $1 == -u && $2 == 'C:\Users\some one\AppData\Roaming' ]] || exit 1
printf '%s\n' "$FAKE_ROAMING"
FAKE
chmod +x "$bin"/*

export PATH=$bin:$PATH
export FAKE_LOG=$tmp/podman.argv
export FAKE_ROAMING="$tmp/some one/Roaming"
export WINAPP_PROGRAM_FILES="$tmp/Program Files"

failures=0
skipped=''
fail() {
    printf 'FAIL  %s\n' "$1"
    shift
    printf '      %s\n' "$@"
    failures=$((failures + 1))
}

# run <dir> <command…>: sets status, out (stdout+stderr); clears the argv log.
run() {
    local dir=$1
    shift
    : >"$FAKE_LOG"
    out=$(cd "$dir" && "$@" 2>&1)
    status=$?
}

# argv <name> <expected podman args…>: the last run succeeded with exactly these.
argv() {
    local name=$1
    shift
    printf '%s\0' "$@" >"$tmp/expected"
    if [[ $status -ne 0 ]]; then
        fail "$name" "exit $status: $out"
    elif ! cmp -s "$tmp/expected" "$FAKE_LOG"; then
        fail "$name" "expected: podman $(printf '%q ' "$@")" \
            "got:      podman $(xargs -0 printf '%q ' <"$FAKE_LOG")"
    else
        printf 'PASS  %s\n' "$name"
    fi
}

# refused <name> <text>…: the last run failed, said each text, and ran nothing.
refused() {
    local name=$1 text
    shift
    if [[ $status -eq 0 ]]; then
        fail "$name" "expected a failure, got exit 0: $out"
        return
    fi
    for text in "$@"; do
        if [[ $out != *"$text"* ]]; then
            fail "$name" "output lacks: $text" "got: $out"
            return
        fi
    done
    if [[ -s $FAKE_LOG ]]; then
        fail "$name" "ran podman $(xargs -0 printf '%q ' <"$FAKE_LOG")"
        return
    fi
    printf 'PASS  %s\n' "$name"
}

mcp_image=localhost/b00t/mcp-for-blender:current
kicad_image=localhost/b00t/kicad-cli:current
keep_id=--userns=keep-id:uid=1000,gid=1000
work="$tmp/a project dir"
mkdir "$work"

run "$work" "$script" build mcp-for-blender
argv build build --pull=newer -t "$mcp_image" "$here/mcp-for-blender"

run "$work" "$script" build kicad-cli 9.0.9
argv build_with_version build --pull=newer --build-arg VERSION=9.0.9 \
    -t "$kicad_image" "$here/kicad-cli"

run "$work" "$script" mcp mcp-for-blender
argv mcp run -i --rm --network=host "$mcp_image"

run "$work" "$script" tool kicad-cli -- pcb export "a b.kicad_pcb" ""
argv tool_mounts_a_cwd_with_spaces run --rm --network=none "$keep_id" \
    -v "$work:/work" -w /work "$kicad_image" pcb export "a b.kicad_pcb" ""

mkdir "$tmp/a:b"
run "$tmp/a:b" "$script" tool kicad-cli -- version
refused tool_in_a_directory_with_a_colon "contains a colon"

run "$work" "$script" tool nope -- version
refused unknown_component "unknown component 'nope'" kicad-cli mcp-for-blender

run "$work" "$script" build ../containers/kicad-cli
refused component_is_a_name_not_a_path "unknown component"

run "$work" "$script" frobnicate kicad-cli
refused unknown_command "usage:"

FAKE_NO_IMAGE=1 run "$work" "$script" mcp mcp-for-blender
refused image_not_built "just winapp build mcp-for-blender"

run "$work" env PATH=/nonexistent "$BASH" "$script" build kicad-cli
refused podman_absent "podman is not installed"

# No Blender on Windows: only an empty leftover version folder.
mkdir -p "$WINAPP_PROGRAM_FILES/Blender Foundation/Blender 4.5"
run "$work" "$script" addon-install mcp-for-blender
refused addon_install_without_blender "Blender is not installed on Windows" \
    "just winapp install blender"

# The newest version folder that has the executable wins (10.0 is newer than 5.3).
for version in 5.3 10.0; do
    mkdir -p "$WINAPP_PROGRAM_FILES/Blender Foundation/Blender $version"
    touch "$WINAPP_PROGRAM_FILES/Blender Foundation/Blender $version/blender.exe"
done
mkdir -p "$WINAPP_PROGRAM_FILES/Blender Foundation/Blender 11.0"
addons="$FAKE_ROAMING/Blender Foundation/Blender/10.0/scripts/addons"
expected="would run: $(printf '%q ' podman run --rm --network=none "$keep_id" \
    -e BLENDERMCP_ADDONS_DIR=/addons -v "$addons:/addons" "$mcp_image" install-addon)"
run "$work" "$script" addon-install mcp-for-blender
if [[ $status -ne 0 || $out != *"${expected% }"* || $out != *--apply* ]]; then
    fail addon_install_dry_run "exit $status" "expected: ${expected% }" "got: $out"
elif [[ -s $FAKE_LOG || -e $FAKE_ROAMING ]]; then
    fail addon_install_dry_run "a dry run ran podman or created folders"
else
    printf 'PASS  addon_install_dry_run\n'
fi

WINAPP_APPDATA="$tmp/other" run "$work" "$script" addon-install mcp-for-blender
other="$tmp/other/Blender Foundation/Blender/10.0/scripts/addons:/addons"
if [[ $status -eq 0 && $out == *"$(printf '%q' "$other")"* ]]; then
    printf 'PASS  addon_install_appdata_override\n'
else
    fail addon_install_appdata_override "exit $status: $out"
fi

run "$work" "$script" addon-install mcp-for-blender --aply
refused addon_install_rejects_a_misspelt_flag "usage:"

run "$work" "$script" addon-install kicad-cli
refused addon_install_without_an_addon "kicad-cli has no add-on"

# --apply, against a temporary %APPDATA%: it creates the folder, then runs.
applied="$tmp/applied/Blender Foundation/Blender/10.0/scripts/addons"
FAKE_NO_IMAGE=1 WINAPP_APPDATA="$tmp/applied" \
    run "$work" "$script" addon-install mcp-for-blender --apply
refused addon_install_apply_without_image "just winapp build mcp-for-blender"
[[ ! -e $tmp/applied ]] || fail addon_install_apply_without_image "created folders"

WINAPP_APPDATA="$tmp/applied" run "$work" "$script" addon-install mcp-for-blender --apply
argv addon_install_apply run --rm --network=none "$keep_id" \
    -e BLENDERMCP_ADDONS_DIR=/addons -v "$applied:/addons" "$mcp_image" install-addon
[[ -d $applied ]] || fail addon_install_apply "did not create $applied"

# A component with an `mcp-project` file sees one project folder and no network.
project_image=localhost/b00t/kicad-mcp:current
project="$tmp/my board"
mkdir "$project" "$tmp/no board"
touch "$project/board.kicad_pro"

served() { # served <name> <mode> <folder>
    argv "$1" run -i --rm --network=none "$keep_id" -v "$3:/work" -w /work \
        -e "KICAD_MCP_OPERATING_MODE=$2" "$project_image"
}

run "$project" "$script" mcp kicad-mcp
served mcp_project_is_offline_and_read_only readonly "$project"

KICAD_MCP_OPERATING_MODE=write run "$project" "$script" mcp kicad-mcp
served mcp_project_write_is_opt_in write "$project"

WINAPP_PROJECT_DIR="$project" run "$work" "$script" mcp kicad-mcp
served mcp_project_dir_override readonly "$project"

run "$tmp/no board" "$script" mcp kicad-mcp
refused mcp_project_needs_a_project "no *.kicad_pro" WINAPP_PROJECT_DIR

WINAPP_PROJECT_DIR="$tmp/absent" run "$work" "$script" mcp kicad-mcp
refused mcp_project_dir_must_exist "no *.kicad_pro"

mkdir "$tmp/c:d"
touch "$tmp/c:d/board.kicad_pro"
run "$tmp/c:d" "$script" mcp kicad-mcp
refused mcp_project_with_a_colon "contains a colon"

# A `network-project` tool is online, so it too sees only a project folder.
fetch_image=localhost/b00t/partreel:current
fetched() { # fetched <name> <folder> <tool args…>
    local name=$1 dir=$2
    shift 2
    argv "$name" run --rm --network=private "$keep_id" -v "$dir:/work" -w /work \
        "$fetch_image" "$@"
}

run "$project" "$script" tool partreel -- add jst_ph_4pin
fetched network_tool_mounts_the_project "$project" add jst_ph_4pin

WINAPP_PROJECT_DIR="$project" run "$work" "$script" tool partreel -- search "jst ph"
fetched network_tool_dir_override "$project" search "jst ph"

run "$work" "$script" tool partreel -- add jst_ph_4pin
refused network_tool_needs_a_project "no *.kicad_pro" WINAPP_PROJECT_DIR

# The just recipes pass their arguments through unchanged.
if command -v just >/dev/null; then
    recipe() { run "$work" just --justfile "$recipes" "$@"; }
    recipe build kicad-cli 9.0.9
    argv just_build build --pull=newer --build-arg VERSION=9.0.9 \
        -t "$kicad_image" "$here/kicad-cli"
    recipe mcp mcp-for-blender
    argv just_mcp run -i --rm --network=host "$mcp_image"
    recipe tool kicad-cli -- pcb "a b"
    argv just_tool run --rm --network=none "$keep_id" \
        -v "$work:/work" -w /work "$kicad_image" pcb "a b"
    recipe addon-install mcp-for-blender
    if [[ $status -eq 0 && $out == *"would run: "* && ! -s $FAKE_LOG ]]; then
        printf 'PASS  just_addon_install\n'
    else
        fail just_addon_install "exit $status: $out"
    fi
else
    printf 'SKIP  just recipes: just is not on PATH\n'
    skipped=' (just recipes SKIPPED)'
fi

if ((failures)); then
    printf '%d failed\n' "$failures"
    exit 1
fi
printf 'all passed%s\n' "$skipped"
