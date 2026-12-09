# Releasing Forgia

Short, checkable steps for one Forgia release. The rules behind each step are in
[docs/fork-versioning.md](docs/fork-versioning.md). The build and publication detail stays in
upstream's [docs/releasing.md](docs/releasing.md).

1. **Decide the bump.** Use the table in `docs/fork-versioning.md`, "Which number to bump": a
   merged upstream batch is a minor bump, a Forgia-only fix is a patch bump. Note the upstream
   version the code is based on (`git show <upstream-commit>:Cargo.toml`) and add the row to the
   "upstream base" table there.

2. **Write the version** in `[workspace.package] version` of the root `Cargo.toml`. No suffix: no
   `-forgia`, no `-rc.1` (see "No pre-release suffix").

3. **Refresh the lock file:** `cargo update --workspace --offline`. Then check `git diff Cargo.lock`
   shows only `version = ` lines of workspace crates.

4. **Run the gate:** `cargo xtask ci`. Fix what it reports; do not push a red branch. If a design
   format change is still pending, run `scripts/fold-format-pending.sh` too (`docs/releasing.md`,
   step 3 of "Choose and prepare the version").

5. **Commit and push to `forgia`:** `git add Cargo.toml Cargo.lock`, commit it as
   `release: Forgia 1.0.0`, then `git push origin forgia`.

6. **Push the release branch.** The release pipeline starts only from `release`
   (`.github/workflows/release.yml`, line 37: `branches: [release]`):
   `git push origin forgia:release`.

   A release starts only when you ask: that push, or a manual dispatch
   (`gh workflow run release.yml --ref forgia`). There is no schedule in this fork, so no nightly
   build runs and no release appears on its own. If a `Release` run shows up with no push from you,
   check it: `.github/workflows/release.yml` must not carry an `on.schedule` block.

7. **Verify the draft.**
   - The tag is `v1.0.0` and the version is `1.0.0`.
   - Rename the title to `Forgia v1.0.0`; the pipeline writes `SolidCraft v1.0.0`.
   - The second line of the notes is `Based on SolidCraft <upstream version>`, above the preamble.
   - Then publish, as `docs/releasing.md`, "Verify and publish", describes.

Never: a suffix in the version, a number that follows upstream, a release without the
`Based on SolidCraft <version>` line, or a forced update of an existing release tag.
