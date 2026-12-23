#!/usr/bin/env bash
# Verify the app as delivered by both the installer and the in-app updater.
# Usage: verify-macos-release.sh <version> <aarch64|x64> <directory of release assets>
set -euo pipefail

version=${1:?missing version}
case ${2:?missing architecture} in
    aarch64) cpu=arm64 ;;
    x64) cpu=x86_64 ;;
    *) echo "Unexpected architecture: $2" >&2; exit 1 ;;
esac
asset="${3:?missing asset directory}/Peko.Desktop_${version}_$2"
work=$(mktemp -d)
cleanup() {
    if [[ -d "$work/dmg" ]]; then
        hdiutil detach "$work/dmg" || return 1
    fi
    rm -r "$work"
}
trap cleanup EXIT

verify_app() {
    local app="$1" info="$1/Contents/Info.plist" binary
    [[ $(plutil -extract CFBundleIdentifier raw -o - "$info") == com.pekobot.desktop ]]
    [[ $(plutil -extract CFBundleShortVersionString raw -o - "$info") == "$version" ]]
    for binary in peko-desktop peko-daemon; do
        lipo "$app/Contents/MacOS/$binary" -verify_arch "$cpu"
    done
    # Check the designated team on both the outer bundle and the separately signed engine.
    local requirement='anchor apple generic and certificate leaf[subject.OU] = "Z36AS78K98" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
    codesign --verify --deep --strict --verbose=2 -R="$requirement" "$app"
    codesign --verify --strict --verbose=2 -R="$requirement" "$app/Contents/MacOS/peko-daemon"
    xcrun stapler validate "$app"
    spctl --assess --type execute --verbose=2 "$app"
}

test -s "$asset.app.tar.gz.sig"
mkdir "$work/update"
tar -xzf "$asset.app.tar.gz" -C "$work/update"
verify_app "$work/update/Peko Desktop.app"
hdiutil attach -readonly -nobrowse -mountpoint "$work/dmg" "$asset.dmg"
verify_app "$work/dmg/Peko Desktop.app"
