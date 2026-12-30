#!/bin/sh
# Builds the File Provider extension and puts it, signed, into an app. Runs on a Mac, with Apple's Command Line Tools.
#
#   build.sh extension OUT VERSION       builds OUT/AsyaDriveFileProvider.appex, not signed yet
#   build.sh sign APP IDENTITY [TEAM]    signs the daemon and the extension in APP. IDENTITY is "-" for a signature
#                                        without a certificate, else the name of one; TEAM is the certificate's team.
#                                        The app itself is signed afterwards, by whoever puts it together, with
#                                        the entitlements this leaves in APP.entitlements beside it.
#   build.sh test                        tests the messages against those of the daemon
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
link=$root/crates/file-provider/src/macos/AsyaDriveLink.h
name=AsyaDriveFileProvider
minimum=13.0

die() {
    echo "build.sh: $*" >&2
    exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

extension() {
    out=$1/$name.appex
    [ ! -e "$out" ] || die "$out is there already"
    mkdir -p "$out/Contents/MacOS"
    for arch in arm64 x86_64; do
        # Its entry is the system's: there is no `main`.
        xcrun swiftc -O -swift-version 5 -parse-as-library -application-extension \
            -module-name "$name" -target "$arch-apple-macos$minimum" \
            -import-objc-header "$link" \
            -framework FileProvider -framework UniformTypeIdentifiers \
            -Xlinker -e -Xlinker _NSExtensionMain \
            -o "$work/$arch" "$here"/*.swift
    done
    lipo -create "$work/arm64" "$work/x86_64" -output "$out/Contents/MacOS/$name"
    cp "$here/Info.plist" "$out/Contents/Info.plist"
    plutil -replace CFBundleShortVersionString -string "$2" "$out/Contents/Info.plist"
    plutil -replace CFBundleVersion -string "$2" "$out/Contents/Info.plist"
}

entitlements() {
    sed "s/@GROUP@/$group/" "$here/$1.entitlements" > "$2"
    plutil -lint -s "$2"
}

sign() {
    app=$1
    identity=$2
    # A group of a team needs nothing but its certificate; one without a team is what a build without any can try.
    group=${3:+$3.}io.github.dogusp.AsyaDrive
    daemon=$app/Contents/MacOS/asya-drived
    extension=$app/Contents/PlugIns/$name.appex
    [ -f "$daemon" ] || die "there is no daemon in $app"
    [ -d "$extension" ] || die "there is no extension in $app"
    hardened="--options runtime --timestamp"
    [ "$identity" != - ] || hardened=
    entitlements program "$app.entitlements"
    entitlements extension "$work/extension"
    # The daemon first: the extension is told what it has to be. The other way round the daemon looks at the extension
    # in its own app when it connects.
    # shellcheck disable=SC2086 # several words, or none
    codesign --force --sign "$identity" $hardened --identifier io.github.dogusp.AsyaDrive.daemon \
        --entitlements "$app.entitlements" "$daemon"
    requirement=$(codesign --display --requirements - "$daemon" 2>/dev/null |
        sed -n 's/^\(# \)\{0,1\}designated => //p')
    [ -n "$requirement" ] || die "the daemon's signature names no requirement"
    plist=$extension/Contents/Info.plist
    plutil -replace AsyaDriveDaemonRequirement -string "$requirement" "$plist"
    plutil -replace NSExtension.NSExtensionFileProviderDocumentGroup -string "$group" "$plist"
    # shellcheck disable=SC2086
    codesign --force --sign "$identity" $hardened --entitlements "$work/extension" "$extension"
    codesign --verify --strict "$daemon"
    codesign --verify --strict "$extension"
}

test_messages() {
    xcrun swiftc -swift-version 5 -o "$work/messages" "$here/Messages.swift" "$here/tests/main.swift"
    "$work/messages" "$root/crates/file-provider/tests/messages.json"
}

case ${1-} in
extension) [ $# -eq 3 ] || die "extension OUT VERSION"; extension "$2" "$3" ;;
sign) [ $# -ge 3 ] || die "sign APP IDENTITY [TEAM]"; sign "$2" "$3" "${4-}" ;;
test) test_messages ;;
*) die "extension, sign or test" ;;
esac
