#!/bin/bash
# 🤓 bootstrap-vendor-ledgrrr — populate vendor/ledgrrr on a fresh clone
#
# vendor/ledgrrr stopped being a git submodule in commit 99417975
# ("convert ledgrrr from submodule to shared worktree"), which dropped it
# from .gitmodules and .git's gitlink so `git submodule update --init`
# no longer touches it. On machines that already had the old submodule
# checkout on disk this was invisible. Until PR #1325, root Cargo.toml still
# had a path dependency on vendor/ledgrrr/crates/b00t-reflect-types, so a
# fresh clone failed to resolve the workspace manifest. The dependency
# now resolves through vendor/b00tyverse/ledgrrr; this script only serves
# standalone ledgrrr tools that still use vendor/ledgrrr. Confirmed live on
# fung1 2026-09-13: `git submodule update --init vendor/ledgrrr` errors
# with "pathspec 'vendor/ledgrrr' did not match any file(s) known to git".
#
# Clone the canonical promptexecution/ledgrrr repo into vendor/ledgrrr if
# standalone ledgrrr tools need it. Safe to run repeatedly.
set -euo pipefail

REPO_ROOT="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
LEDGRRR_DIR="${REPO_ROOT}/vendor/ledgrrr"
LEDGRRR_URL="https://github.com/PromptExecution/ledgrrr.git"

if [ -f "${LEDGRRR_DIR}/Cargo.toml" ]; then
  echo "vendor/ledgrrr already populated, nothing to do"
  exit 0
fi

echo "vendor/ledgrrr missing or empty — cloning ${LEDGRRR_URL}"
rm -rf "${LEDGRRR_DIR}"
git clone --depth 1 --branch main "${LEDGRRR_URL}" "${LEDGRRR_DIR}"
