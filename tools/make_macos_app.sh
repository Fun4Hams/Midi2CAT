#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build ShackHub.app and a .dmg from a built binary (macOS only).
#   tools/make_macos_app.sh <binary> <version> <out-dir>
set -eu
BIN=$1 VERSION=$2 OUT=$3
APP="$OUT/ShackHub.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/shackhub"
cp packaging/icons/shackhub.icns "$APP/Contents/Resources/"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
# Not signed with a developer certificate: an ad-hoc signature lets it run
# on Apple silicon; the first start needs right-click > Open.
codesign --force --deep --sign - "$APP"
STAGE="$OUT/dmg"
rm -rf "$STAGE" && mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname ShackHub -srcfolder "$STAGE" -ov -format UDZO "$OUT/ShackHub-$VERSION.dmg"
rm -rf "$STAGE"
