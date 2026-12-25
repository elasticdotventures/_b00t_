#!/usr/bin/env bash
# Podman components for winapp: each folder next to this script that holds a
# Containerfile is one, built as localhost/b00t/<folder>:current.
set -euo pipefail

usage='usage: components.sh build <component> [version]
       components.sh mcp <component>
       components.sh tool <component> [-- args...]
       components.sh addon-install <component> [--apply]'

die() {
    printf '%s\n' "$@" >&2
    exit 1
}

# Builtins only, so a broken PATH still gets a clear message below.
here=${BASH_SOURCE[0]%/*}
[[ $here != "${BASH_SOURCE[0]}" ]] || here=.
here=$(cd "$here" && pwd)

# Lets a container user with uid 1000 write to mounted folders as the caller.
keep_id=--userns=keep-id:uid=1000,gid=1000

need_podman() {
    command -v podman >/dev/null || die "podman is not installed (not on PATH)"
}

need_image() {
    need_podman
    podman image exists "$image" ||
        die "$image is not built; run: just winapp build $component"
}

# Sets `project` to the one folder a project component may see: the current
# directory or WINAPP_PROJECT_DIR, which must hold a file matching the glob in $1.
project_dir() {
    local pattern dir file found=''
    pattern=$(<"$1")
    dir=${WINAPP_PROJECT_DIR:-$PWD}
    # shellcheck disable=SC2231 # the pattern is meant to expand
    for file in "$dir"/$pattern; do
        [[ ! -f $file ]] || found=1
    done
    [[ -n $found ]] || die "no $pattern in $dir" \
        "run from the project folder, or set WINAPP_PROJECT_DIR to it"
    # podman reads a relative -v path as a volume name, a colon as its end.
    project=$(cd "$dir" && pwd)
    [[ $project != *:* ]] ||
        die "cannot mount $project: the directory name contains a colon"
}

# A component with an `mcp-project` file gets its project at /work and no
# network, read-only tools unless asked for more.
mcp_project() {
    project_dir "$here/$component/mcp-project"
    need_image
    exec podman run -i --rm --network=none "$keep_id" -v "$project:/work" -w /work \
        -e "KICAD_MCP_OPERATING_MODE=${KICAD_MCP_OPERATING_MODE:-readonly}" "$image"
}

# A tool that downloads (`network-project` file) is online, so it is held to
# a project folder too.
network_tool() {
    project_dir "$here/$component/network-project"
    need_image
    exec podman run --rm --network=private "$keep_id" -v "$project:/work" -w /work \
        "$image" "$@"
}

# Version folder (5.3) of the newest Blender on Windows that has blender.exe.
blender_version() {
    local root=${WINAPP_PROGRAM_FILES:-/mnt/c/Program Files}/Blender\ Foundation
    local dir version best='' major minor
    for dir in "$root/Blender "*; do
        [[ -f $dir/blender.exe ]] || continue
        version=${dir##*/Blender }
        [[ $version =~ ^[0-9]+\.[0-9]+$ ]] || continue
        major=${version%.*} minor=${version#*.}
        if [[ -z $best ]] || ((major > ${best%.*} ||
            (major == ${best%.*} && minor > ${best#*.}))); then
            best=$version
        fi
    done
    [[ -n $best ]] || die "Blender is not installed on Windows (no blender.exe under $root)." \
        "Install it first: just winapp install blender --apply"
    printf '%s\n' "$best"
}

# The Windows %APPDATA% folder as a WSL path.
appdata() {
    if [[ -n ${WINAPP_APPDATA-} ]]; then
        printf '%s\n' "$WINAPP_APPDATA"
        return
    fi
    local win
    # cmd.exe warns on stderr when started outside a Windows drive.
    win=$(cmd.exe /c echo %APPDATA% </dev/null 2>/dev/null) || win=''
    win=${win%$'\r'}
    [[ -n $win && $win != *%* ]] || die "cmd.exe did not report %APPDATA%"
    wslpath -u "$win"
}

addon_install() {
    local apply=''
    case "$*" in
    '') ;;
    --apply) apply=1 ;;
    *) die "$usage" ;;
    esac
    [[ -f $here/$component/blender-addon ]] || die "$component has no add-on to install"

    local version roaming addons
    version=$(blender_version)
    roaming=$(appdata)
    addons="$roaming/Blender Foundation/Blender/$version/scripts/addons"
    local run=(podman run --rm --network=none "$keep_id"
        -e BLENDERMCP_ADDONS_DIR=/addons -v "$addons:/addons" "$image" install-addon)

    if [[ -z $apply ]]; then
        local line
        printf -v line '%q ' "${run[@]}"
        printf 'would create (if missing): %s\n' "$addons"
        printf 'would run: %s\n' "${line% }"
        printf 'nothing changed; add --apply to do it\n'
        return
    fi
    need_image
    mkdir -p "$addons"
    exec "${run[@]}"
}

(($# >= 2)) || die "$usage"
command=$1 component=$2
shift 2

case $command in
build | mcp | tool | addon-install) ;;
*) die "$usage" ;;
esac

if [[ $component == */* || ! -f $here/$component/Containerfile ]]; then
    available=()
    for file in "$here"/*/Containerfile; do
        file=${file%/Containerfile}
        available+=("${file##*/}")
    done
    die "unknown component '$component'; available: ${available[*]}"
fi
image=localhost/b00t/$component:current

case $command in
build)
    (($# <= 1)) || die "$usage"
    need_podman
    build_args=()
    [[ -z ${1-} ]] || build_args=(--build-arg "VERSION=$1")
    exec podman build --pull=newer "${build_args[@]}" -t "$image" "$here/$component"
    ;;
mcp)
    (($# == 0)) || die "$usage"
    [[ ! -f $here/$component/mcp-project ]] || mcp_project
    need_image
    # Stdout is the MCP channel: nothing else may print there.
    exec podman run -i --rm --network=host "$image"
    ;;
tool)
    [[ ${1-} != -- ]] || shift
    [[ ! -f $here/$component/network-project ]] || network_tool "$@"
    # podman reads a colon in -v as the end of the host path.
    [[ $PWD != *:* ]] ||
        die "cannot mount $PWD: the directory name contains a colon; run from another directory"
    need_image
    exec podman run --rm --network=none "$keep_id" -v "$PWD:/work" -w /work "$image" "$@"
    ;;
addon-install)
    addon_install "$@"
    ;;
esac
