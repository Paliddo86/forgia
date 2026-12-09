#!/usr/bin/env bash
# Build and package Forgia for FreeBSD:
#
#   $DIST/forgia-<version>-freebsd-x86_64.tar.gz   a /usr/local-style tree:
#       forgia-<version>-freebsd-x86_64/{bin, share/applications, share/icons, share/mime,
#       share/metainfo, share/doc/forgia}
#
# Install by copying the tree's contents into /usr/local:
#   tar -xzf forgia-<version>-freebsd-x86_64.tar.gz --strip-components 1 -C /usr/local
#
# Usage: packaging/freebsd/package.sh [--skip-build]
# Needs: bash, cargo, and the packages installed by release.yml's FreeBSD job.
# Adapted from PhotoCraft's packaging (storytold/photocraft, Apache-2.0; see ATTRIBUTION.md).
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
LINUX="$ROOT/assets/platforms/linux"

SKIP_BUILD=0
while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    -h | --help) sed -n '2,13p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

# FreeBSD's uname says amd64; release file names use x86_64 like the Linux ones.
case "$(uname -m)" in
  amd64 | x86_64) ARCH=x86_64 ;;
  arm64 | aarch64) ARCH=aarch64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 2 ;;
esac
BASENAME="$FILE_STEM-$VERSION-freebsd-$ARCH"
echo "==> $PRODUCT_NAME $VERSION for FreeBSD $ARCH"

# The release VM has 12 GB; full parallelism on the biggest crates runs it out of memory.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
if [ "$SKIP_BUILD" = 0 ]; then
  (cd "$ROOT" && cargo build --release --locked -p solidcraft -p solidcraft-cli)
fi
WORK="$CARGO_TARGET_DIR/freebsd-package"
STAGE="$WORK/$BASENAME"
BIN="$CARGO_TARGET_DIR/release"
rm -rf "$WORK"

# FreeBSD's install(1) has no -D: create the directories first.
mkdir -p "$STAGE/bin" "$STAGE/share/applications" "$STAGE/share/mime/packages" \
  "$STAGE/share/metainfo" "$STAGE/share/icons" "$STAGE/share/doc/$FILE_STEM" "$STAGE/share/$FILE_STEM"
install -m 755 "$BIN/$BIN_NAME" "$STAGE/bin/$BIN_NAME"
# One engine binary per package: forgia-cli is the launcher that starts bin/forgia as the
# CLI (apps/solidcraft-cli/src/bundle_stub.rs). The real CLI ships in the CLI archive below.
install -m 755 "$BIN/$CLI_NAME-bundle" "$STAGE/bin/$CLI_NAME"
strip "$STAGE/bin/$BIN_NAME" "$STAGE/bin/$CLI_NAME" 2>/dev/null || true
# The crash symbol index: the app ships stripped, so its frame names live here
# (docs/crash-reports.md). Written from the unstripped binary; strip does not move addresses.
(cd "$ROOT" && cargo xtask symbols "$BIN/$BIN_NAME" --out "$WORK/index/$PRODUCT_NAME.sym.gz")
install -m 644 "$WORK/index/$PRODUCT_NAME.sym.gz" "$STAGE/share/$FILE_STEM/$PRODUCT_NAME.sym.gz"
# The desktop entry, MIME type, metainfo and icons are the freedesktop files Linux ships.
install -m 644 "$LINUX/$APP_ID.desktop" "$STAGE/share/applications/$APP_ID.desktop"
install -m 644 "$LINUX/$APP_ID.workshop-links.desktop" "$STAGE/share/applications/$APP_ID.workshop-links.desktop"
install -m 644 "$LINUX/$APP_ID.mime.xml" "$STAGE/share/mime/packages/$APP_ID.xml"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@DATE@/$SOLIDCRAFT_BUILD_DATE/g" \
  "$LINUX/$APP_ID.metainfo.xml.in" >"$STAGE/share/metainfo/$APP_ID.metainfo.xml"
make_icons "$BIN/$CLI_NAME" "$WORK/icons"
cp -R "$WORK/icons/hicolor" "$STAGE/share/icons/"
copy_docs "$STAGE/share/doc/$FILE_STEM"

# The real CLI alone, for headless use and the Python client (packaging/python/wheels.sh).
CLI_DIR="$WORK/cli/$CLI_NAME-$VERSION-freebsd-$ARCH"
mkdir -p "$CLI_DIR"
install -m 755 "$BIN/$CLI_NAME" "$CLI_DIR/$CLI_NAME"
strip "$CLI_DIR/$CLI_NAME" 2>/dev/null || true
copy_docs "$CLI_DIR"
tar -C "$WORK/cli" -czf "$DIST/$CLI_NAME-$VERSION-freebsd-$ARCH.tar.gz" "$CLI_NAME-$VERSION-freebsd-$ARCH"
echo "wrote $DIST/$CLI_NAME-$VERSION-freebsd-$ARCH.tar.gz"

for f in bin/$BIN_NAME bin/$CLI_NAME share/$FILE_STEM/$PRODUCT_NAME.sym.gz "share/applications/$APP_ID.desktop" "share/applications/$APP_ID.workshop-links.desktop" \
  "share/icons/hicolor/256x256/apps/$APP_ID.png" "share/icons/hicolor/256x256/mimetypes/$APP_ID.part.png" share/doc/$FILE_STEM/LICENSE-MIT \
  share/doc/$FILE_STEM/LICENSE-APACHE share/doc/$FILE_STEM/THIRD-PARTY-LICENSES.txt; do
  if [ ! -e "$STAGE/$f" ]; then echo "error: $f is missing from the package" >&2; exit 1; fi
done

tar -C "$WORK" -czf "$DIST/$BASENAME.tar.gz" "$BASENAME"
echo "wrote $DIST/$BASENAME.tar.gz"
"$STAGE/bin/$CLI_NAME" --version
echo "==> done"
