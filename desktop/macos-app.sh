#!/bin/sh
# Make narsil.app around a desktop build of narsil, for a release:
#
#   desktop/macos-app.sh <the built program> <the folder to make it in> <the version>
#
# The bundle is Info.plist, the icon, and the program as Contents/MacOS/narsil.
# `narsil ui --install` makes the same thing around the program it is run from
# (src/desktop/install.rs); this is for a program built for another Mac than
# the one doing the building.
set -eu
program=$1 into=$2 version=$3
here=$(cd "$(dirname "$0")" && pwd)
app=$into/narsil.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
cp "$here/icons/icon.icns" "$app/Contents/Resources/narsil.icns"
cp "$program" "$app/Contents/MacOS/narsil"
chmod 755 "$app/Contents/MacOS/narsil"
# Not signed with a developer certificate: signed for whoever runs it, which is
# what Apple silicon asks before it will run anything at all.
if command -v codesign >/dev/null 2>&1; then
  codesign --force --sign - "$app"
fi
echo "$app"
