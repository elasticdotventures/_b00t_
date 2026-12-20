# Fresh WSL2 instance as a Rust build/CI host

Non-obvious fixes from bringing up a host (app4dog/workspace#295, 2026-12-08).

## `ssh host 'cargo --version'` says command not found

`ssh host cmd` runs a non-interactive bash. Ubuntu's bash does read `~/.bashrc` then, but
the stock "if not running interactively, return" guard exits before any PATH line.
`~/.profile` does not help (login shells only, and ignored when `~/.bash_profile` exists).

Put the environment in its own silent, idempotent file and source it **above the guard**:

```bash
# ~/.config/b00t/path.sh
for _d in "$HOME/.local/bin" "$HOME/.cargo/bin"; do
    case ":$PATH:" in *":$_d:"*) ;; *) PATH="$_d:$PATH" ;; esac
done
unset _d
export PATH
export BASH_ENV="$HOME/.config/b00t/path.sh"   # scripts and cron-spawned bash

# first lines of ~/.bashrc
[ -r "$HOME/.config/b00t/path.sh" ] && . "$HOME/.config/b00t/path.sh"
```

Verify: `ssh localhost 'cargo --version; just --version; b00t --version'`

## Empty mode-000 files where symlinks should be

A migrated or restored home can hold zero-byte `----------` files in place of symlinks.
Symptoms: `git stash`/`git status` fail with `Permission denied`, git shows `T` (typechange),
`~/.cargo/bin/<tool>: Permission denied`.

```bash
find . -type f -perm 000 -size 0          # list them
git ls-files -s -- <path>                 # 120000 means git expects a symlink
rm <path> && git checkout HEAD -- <path>  # restore (only if empty)
```

## Limit memory use on small hosts

An 11 GB host: set `CARGO_BUILD_JOBS=4` and, unless you need a debugger,
`CARGO_PROFILE_DEV_DEBUG=0`. Full debuginfo makes large integration-test binaries and
multi-GB `rust-lld` processes. Put both in the same `path.sh` so ssh commands get them.

## `cargo-husky` build script fails with a custom `CARGO_TARGET_DIR`

It walks up from `OUT_DIR` to find `.git`. If `$HOME` is itself a git work tree, a target
dir under `$HOME` but outside the checkout resolves to `$HOME` and the build fails with
`User hooks directory is not found`. Keep `target/` inside the checkout.
