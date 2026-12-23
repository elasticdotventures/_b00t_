---
name: b00t-executive-beta
description: Test a b00t CLI build as a downstream executive operator. Use when checking a pull request, comparing a candidate with an installed build, or investigating missing prerequisites, mixed profiles, invalid whoami JSON or an unexpected agent identity.
---

# Validate an executive profile

Decide whether one revision works for a downstream user. Record what you actually tested and which claims still need a live check.

## Establish the scope

1. Use a trusted checkout. Record the base, candidate commit, executable path and platform. Inspect the patch and check related issues before executing candidate code. Keep unreviewed code away from credentials, production profiles and live workers.
2. Use the b00t MCP interface when available. For CLI regressions invoke the actual candidate by absolute path. Follow the repository worktree instructions and set `CARGO_TARGET_DIR="$HOME/.cache/b00t-cargo-target"` before Cargo. Snapshot a shared-target build outside the target directory before another checkout builds over it.
3. Run `b00t whoami --role=executive`, `b00t blessing --manifest --role=executive --format=json` and `b00t task list` in the intended trusted project. Learn the prerequisites you need. A manifest describes dependencies. It grants no additional OS permissions. Check `b00t hive status` before allocating hardware or starting inference.

## Reproduce and verify

From a checkout containing the test recipe, compare two reviewed binaries against the same fixtures. Set `BASE` and `CANDIDATE` to the absolute paths of the respective standalone `b00t-cli` executables.

```sh
B00T_TEST_BINARY="$BASE" just executive-profile-test
B00T_TEST_BINARY="$CANDIDATE" just executive-profile-test
```

The suite creates isolated home, legacy, project and custom stores. An empty child PATH keeps doctor probes from resolving the host shell or curl. The executable can still perform native probes, including loopback checks. Use OS isolation for untrusted binaries.

Check that explicit paths win, missing stores fail closed, and a source clone beside unrelated projects does not supply their roles. Check that JSON consumers can parse all of stdout and that explicit identity overrides harness detection. A ready capability indicates a matching datum. Check live service health separately.

- For another failure, reduce it to one command and a synthetic JSON fixture. Run the failing test before changing the code. Patch the component that owns the behavior. Repeat the fixture and focused unit tests.
- Track the work with `b00t task`. Ask an independent reviewer to test the same revision from a clean profile when delegation is authorized. Provide the contract, reproduction, paths and forbidden side effects. Request a brief verdict and one evidence line. Resolve conflicting observations before closing the task.
- Record reusable lessons with `b00t lfmf` from the intended checkout. Check the first ten entries with `b00t lfmf advice <tool>`. For longer files, use `b00t learn <tool> --search "<distinctive phrase>" --limit 5` and check the returned text against the saved lesson. In an isolated filesystem fallback test, verify that an unrelated query yields no rows. A live vector index can also return related material. Inspect the resulting diff. Keep private inventories, machine details, credentials and unrelated work out of upstream changes.

## Return evidence

Report the tested revision, exact verification command, result line, reviewer verdict and remaining limitations. Distinguish a passing fixture, a working installed CLI and a deployed service. Close only the verified task after the scoped commit passes its checks.
