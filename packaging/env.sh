# shellcheck shell=bash
# Shared setup for the packaging scripts. Source it: `. "$(dirname "$0")/../env.sh"`.
# Adapted from PhotoCraft's packaging (storytold/photocraft, Apache-2.0; see ATTRIBUTION.md).
#
# Exports:
#   ROOT                    workspace root
#   VERSION                 [workspace.package] version from Cargo.toml (override: SOLIDCRAFT_VERSION)
#
#   PRODUCT_NAME            the product's name, as a person reads it (Forgia)
#   FILE_STEM               the stem of every published file name (forgia-<version>-…)
#   BIN_NAME                the app's program, and the name of the file that holds it (forgia)
#   CLI_NAME                the command-line program (forgia-cli)
#
#   DIST                    output directory for release artifacts (default: $ROOT/dist/release)
#   SOLIDCRAFT_BUILD_DATE   UTC build date, YYYY-MM-DD
#   CARGO_TARGET_DIR        cargo's target dir (default: $ROOT/target)
#
# The Cargo packages keep their upstream names (`solidcraft`, `solidcraft-cli`, …) so that a merge
# from upstream stays small; only the programs they build and the files released carry the fork's
# name (`[[bin]]` in apps/*/Cargo.toml).

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export ROOT

# The version lives in one place: `[workspace.package] version` in the root Cargo.toml.
workspace_version() {
  awk '
    /^\[/ { in_pkg = ($0 == "[workspace.package]") ; next }
    in_pkg && $1 == "version" { gsub(/[" ]/, "", $3); print $3; exit }
  ' "$ROOT/Cargo.toml"
}

VERSION="${SOLIDCRAFT_VERSION:-$(workspace_version)}"
if [ -z "$VERSION" ]; then
  echo "error: could not read [workspace.package] version from $ROOT/Cargo.toml" >&2
  exit 1
fi
export VERSION

DIST="${DIST:-$ROOT/dist/release}"
mkdir -p "$DIST"
DIST="$(cd "$DIST" && pwd)"
export DIST

export SOLIDCRAFT_BUILD_DATE="${SOLIDCRAFT_BUILD_DATE:-$(date -u +%Y-%m-%d)}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

# The fork's name, in the one place the packaging scripts read it: the product as a person reads it,
# the stem of every published file name, the app's program and the CLI's. The app id below is the
# same fork (`io.github.paliddo86.forgia`).
PRODUCT_NAME=Forgia
export PRODUCT_NAME
FILE_STEM=forgia
export FILE_STEM
BIN_NAME=forgia
export BIN_NAME
CLI_NAME=forgia-cli
export CLI_NAME
# The reverse-DNS id: Flatpak app id, desktop, metainfo and MIME file names, icon name and the
# window's Wayland app_id / X11 class. Earlier releases used io.tangencylabs.solidcraft (up to the
# fork's own id) and ai.storyteller.solidcraft (0.8 until then); the Flatpak repository rebases them
# to this one (packaging/flatpak-site.sh, docs/compatibility.md).
APP_ID=io.github.paliddo86.forgia
export APP_ID

# Emit a GitHub Actions warning (plain stderr outside Actions).
warn() {
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::warning::$*"; else echo "warning: $*" >&2; fi
}

# Copy the licence, notice and readme files into a package directory. The programs also carry
# them (Help > About > Licences, `forgia-cli licences`).
copy_docs() {
  local dest="$1" f
  for f in README.md LICENSE-MIT LICENSE-APACHE NOTICE THIRD-PARTY-LICENSES.txt; do
    if [ -f "$ROOT/$f" ]; then cp "$ROOT/$f" "$dest/"; fi
  done
}

# Copy canonical package exports; $1 is retained for callers' CLI argument compatibility.
make_icons() {
  local out="$2" s
  for s in 16 24 32 48 64 128 256 512; do
    mkdir -p "$out/hicolor/${s}x${s}/apps"
    cp "$ROOT/assets/icons/app/linux/exports/hicolor/${s}x${s}/apps/$APP_ID.png" "$out/hicolor/${s}x${s}/apps/$APP_ID.png" || return
    # The file types' document icons, named in the shared-mime-info file (Part, Assembly, Drawing,
    # Drawing Template). Their names start with the app id, so the Flatpak exports them too.
    mkdir -p "$out/hicolor/${s}x${s}/mimetypes"
    cp "$ROOT/assets/icons/documents/linux/exports/hicolor/${s}x${s}/mimetypes/"*.png "$out/hicolor/${s}x${s}/mimetypes/" || return
  done
  cp "$ROOT/assets/icons/app/windows/exports/solidcraft.ico" "$out/solidcraft.ico"
}
