# Publishing releases

Follow [the branch and PR policy](../CONTRIBUTING.md#branching-and-pull-requests).
For an authorized end-to-end release, use the following sequence. Resume from
the first unfinished step if a PR, tag, or draft already exists.

1. **Prepare a fresh version.** Check remote tags and GitHub Releases. A deleted
   [immutable release](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)
   still reserves its tag name. Skip previously published names, including
   `v0.0.4`. Set the package version in `Cargo.toml`, run
   `cargo update -p with-my-llm --offline`, and review the lockfile diff.
   Run `python3 scripts/check_release.py vX.Y.Z` and the
   [local checks](../CONTRIBUTING.md#local-checks) before committing.
2. **Integrate the task PR.** Push the task branch and open its PR to `dev`.
   Review feedback, check CI for the current head, and merge when eligible.
   Use `gh pr checks NUMBER --required --watch` and verify the expected checks
   are present. For each merge, use `--match-head-commit` with the tested SHA.
3. **Promote the tested tree.** Fetch both branches and run
   `python3 scripts/check_release.py vX.Y.Z --promotion` from the repository
   root (Python 3.11+, Git 2.38+). This simulates merging `origin/dev` into
   `origin/main` without changing branches. It accepts earlier promotion
   commits when the resulting files match `dev`. Follow the contributor policy
   for any differences or conflicts. Open the `dev` → `main` PR, verify CI and
   review feedback, then merge with a merge commit. Recheck if either tip moves.
   When the repository has no `dev`, the task PR targets `main` and this
   promotion step is omitted.
4. **Tag the merged commit.** Obtain the merged PR's `mergeCommit.oid` from
   `gh pr view`. Fetch `origin/main` and confirm that it points to this commit
   and that the merged tree matches the tested tree. Push only the matching
   tag, for example `git push origin "$merge_sha:refs/tags/$tag"`. Never force
   or move a tag. If it already points to the correct commit, inspect its
   existing workflow instead. Stop if it points elsewhere.
5. **Verify publication.** Check the remote tag SHA and watch the tag's
   [CI run](../.github/workflows/ci.yml) through publication. Confirm the
   latest release contains all four archives and their four checksums. End
   the release here. The next task starts from the development branch.

## Recovery

The tag workflow validates the version, builds all four targets, checks Linux
static linking and archive checksums, and uploads to a draft before publishing.
For an interrupted upload, verify the tag and draft, then rerun the failed jobs
on the same tag. A published release is final. Never delete it to retry a job.

The updater expects `wmlm-<target>.tar.gz` containing exactly one regular file named `wmlm`, plus `wmlm-<target>.tar.gz.sha256`. The checksum detects corrupted downloads; it is not an independent publisher signature.

See [contributor checks](../CONTRIBUTING.md) before creating a release commit. The release pipeline is defined in [ci.yml](../.github/workflows/ci.yml).

## Installation script

The repository-root `install-wmlm.sh` installs the latest GitHub Release using the same archive names and SHA-256 files as the updater. Keep these assets compatible with both clients. The README links to the script on the `main` branch through `raw.githubusercontent.com`; that URL requires the script to be published on that branch. No GitHub Pages site is required.

The installer resolves the latest release tag once, verifies the archive checksum and contents, then stages the executable in the destination filesystem before replacing it. Its default destination is `~/.local/bin`; `WMLM_INSTALL_DIR` overrides it. Offline fixture tests run with `python3 scripts/test_installer.py` and are included in CI on Linux and macOS.
