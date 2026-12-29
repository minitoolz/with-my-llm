# Agent instructions

## Required contributor rules

Before making any repository change, read [CONTRIBUTING.md](CONTRIBUTING.md)
and strictly follow its rules, including
[Branching and pull requests](CONTRIBUTING.md#branching-and-pull-requests), local
checks, and documentation audiences. These requirements apply to coding agents
for every task, including documentation and agent-instruction changes.

`CONTRIBUTING.md` is the source of truth for branching policy. Follow its stated
exceptions only under their documented conditions; do not invent additional
exceptions or bypass repository protections. Keep the policy there rather than
duplicating it in this file.

## Release requests

Follow [Publishing releases](docs/releasing.md) and the branching policy above.
When the user authorizes an end-to-end release, carry that authorization through
PR creation, CI, permitted merges, tag push, and verification. Report the PRs,
tag commit, workflow result, and release URL. Respect narrower requests such as
a version bump or PR only. If a step is blocked, preserve existing progress and
identify the exact missing permission, check, or conflict.

## CI checks before committing

Before creating a commit, read `.github/workflows/ci.yml` and run the CI checks
locally. Keep the commands aligned with the workflow as it changes. The current
checks are:

```sh
sh -n install-wmlm.sh
python3 scripts/test_installer.py
python3 scripts/test_check_release.py
cargo fmt --all -- --check
cargo test --locked
cargo build --locked
python3 scripts/smoke_tui.py
cargo clippy --locked --all-targets -- -D warnings
```

Build before running the TUI smoke test so it exercises the current source.
Fix failures and rerun the affected checks before committing. Report any checks
that could not run locally, including Rust 1.86 compatibility or platform-specific
builds; do not claim those checks passed.

If the commit is pushed, check the GitHub Actions run for that commit and report
its status. Investigate and fix CI failures caused by the changes.

## README audience: strict rule

`README.md` must remain human-user-centric. Only include information that helps
people understand, install, configure, use, update, or troubleshoot with-my-llm.
Describe observable behavior and practical choices in user-facing terms.

Do not add coding-agent instructions, contributor workflows, CI checklists,
release-publishing procedures, internal architecture, implementation algorithms,
or exhaustive parsing and edge-case specifications to the README. Instructions
for coding agents belong in `AGENTS.md`; contributor workflows belong in
`CONTRIBUTING.md` or linked documents under `docs/`; implementation details belong
in `docs/implementation.md`; release procedures belong in `docs/releasing.md`.

When documenting a feature or fix, keep only the user-relevant behavior, setup,
limitations, and troubleshooting in the README. Put supporting technical details
in the appropriate contributor document and keep them accurate when behavior
changes. A brief link to `CONTRIBUTING.md` is allowed; do not duplicate its contents
in the README. Review every README change against this rule before finishing.
