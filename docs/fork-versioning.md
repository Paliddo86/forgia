# Versioning Forgia

Forgia is an unofficial fork of [SolidCraft](https://github.com/tangency-labs/solidcraft):
repository `github.com/Paliddo86/forgia`, default branch `forgia`. Forgia carries its own version
number and never follows the upstream number. The two release on different schedules, so a number
on its own says nothing about which upstream code a Forgia build contains; the release notes say
that in one fixed line.

The version lives in one place: `[workspace.package] version` in the root `Cargo.toml`
(`.github/workflows/release.yml`, lines 3-5: "The version comes from `[workspace.package]` in
Cargo.toml"). It is never read from a tag, and a tag alone starts no release.

## Which number to bump

| Event | Bump | Example |
|---|---|---|
| First Forgia release | none, it starts at a whole number | `1.0.0` |
| Absorbing upstream: merging a SolidCraft release, or a batch of upstream `main` | minor | `1.0.0` → `1.1.0` |
| Forgia's own fix, with no upstream code merged | patch | `1.0.0` → `1.0.1` |
| A break in Forgia's behaviour, design format or command schemas, after `1.0.0` | major | `1.1.0` → `2.0.0` |
| Documentation or tests only | none; it waits for the next bump | — |
| Anything pre-release | never | see [No pre-release suffix](#no-pre-release-suffix) |

- One version per batch. Merge several upstream releases together and it is still one minor bump.
- A patch release changes nothing about the upstream base: its note line names the same upstream
  version as the release before it.
- Upstream's own rules for patch, minor and major (`docs/releasing.md`, "Choose and prepare the
  version") describe upstream's releases, not Forgia's.

## The upstream base of each release

| Forgia | Based on | Note |
|---|---|---|
| `1.0.0` | SolidCraft `0.58.3` | First Forgia release, in preparation. `feat/f3d-import` was written against `0.54.0` and adapted to `0.58.3` |

Add one row per release, in order. Read the base off the upstream commit the branch sits on, not
off a tag: `git show <upstream-commit>:Cargo.toml` and `[workspace.package] version` in it. A nearby
tag (`git describe --tags <upstream-commit>`) is a cross-check only. At the time of writing the tree
carries upstream `0.58.3`; upstream `0.59.0` is published but is not merged here.

## Release notes

Every Forgia release uses this shape:

```
Forgia v1.0.0

Based on SolidCraft 0.58.3

First Forgia release.

- New: import Fusion 360 archives (`.f3d`): bodies, sketches, parameters and history.
- New: the Forgia name, app ID, icon and the `forgia-dark` / `forgia-light` themes.
- Changed: the download links send the user to this fork's releases.
- Fixed: <one line, plain English>
```

- The title is `Forgia v<version>`, with nothing appended.
- Line 1 is the title, line 3 is `Based on SolidCraft <version>`, always in English, always that
  wording, with the version from the table above. Then a blank line, one sentence on the release,
  and the change list.
- One change per line, plain English, no marketing, no version numbers of upstream in the list
  itself (the base line carries them).
- The pipeline writes neither line in that form yet: it titles the draft `SolidCraft
  v<version>` (`.github/workflows/release.yml`, lines 903 and 911) and starts the body with the
  preamble in `.github/release-notes.md`. Rename the draft and put the base line above that preamble
  while verifying the draft, before publishing it. Changing the workflow and the preamble to do it
  is a separate change.

## No pre-release suffix

The version string is `MAJOR.MINOR.PATCH` and nothing else: no `-forgia`, no `-rc.1`, no `-beta`.
Three rules meet here, and the first two hide the release from the in-app update check:

1. `.github/workflows/release.yml`, line 115:
   `case "$VERSION" in *-*) pre=true ;; *) pre=false ;; esac`. Any `-` in the version makes the
   whole release a pre-release; the file says so at line 7 too ("A version with a suffix
   (0.2.0-rc.1) is a pre-release"). The release job then hands that on: line 904,
   `--target "$GITHUB_SHA" --prerelease="$PRERELEASE"`.
2. `crates/ui-egui/src/update.rs`, lines 545-546: `if v.get("draft")…unwrap_or(false) ||
   v.get("prerelease")…unwrap_or(false) { return Err(FetchError::Failed("the latest release is a
   prerelease".into())); }`. A pre-release is never accepted as the latest release (the comment at
   line 520 says GitHub does not return one there either).
3. `crates/ui-egui/src/update.rs`, line 118:
   `latest.pre.is_empty() && latest > comparable(&current)`. Only a stable release is offered, and
   `comparable()` (line 94) strips the `nightly` marker alone, not any other one.

So a `1.0.0-forgia` build would install, check for updates and never find one. A `+` suffix is no
way out either: line 107 of `release.yml` only accepts `1.2.3` or `1.2.3-rc.1` shapes, and line 108
fails the job with "Cargo.toml must contain a version like 1.2.3 or 1.2.3-rc.1".

## Bump procedure

1. Set `[workspace.package] version` in the root `Cargo.toml`.
2. Run `cargo update --workspace --offline`. It refreshes the versions of the workspace's own crates
   in `Cargo.lock`, needs no network, and changes no dependency version.
3. Read `git diff Cargo.lock`: only `version = ` lines of workspace crates may change. A dependency
   version in the diff means something else slipped in.
4. Run `cargo xtask ci`.
5. Commit `Cargo.toml` and `Cargo.lock` with the change they release, then follow
   `RELEASING-FORGIA.md`.

## How this fits docs/releasing.md

- `docs/fork-versioning.md` (this file) decides **which number** a Forgia release carries and how
  its notes open.
- `docs/releasing.md` is upstream's document and stays valid for **how a release is built and
  published**: the draft, the package checks, signing, verification, publication, nightlies.
- Where the two disagree about the number, this file wins. Wording that names SolidCraft in a
  Forgia release title or note is corrected by hand while the draft is verified, as above.
