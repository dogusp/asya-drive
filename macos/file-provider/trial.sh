#!/bin/sh
# The smallest trial of the File Provider on a Mac: builds an app that has nothing but the extension and
# `examples/trial.rs` in the daemon's place, signs it, and runs it.
#
#   trial.sh [IDENTITY [TEAM]]     without anything: a signature without a certificate
#
# It shows a folder "Trial" in Finder for a minute or two, with made-up files, and takes it away again. The app is built
# below ~/Applications, where macOS looks for extensions, and is deleted at the end.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
app="$HOME/Applications/Asya Drive Trial.app"
contents=$app/Contents
extension=$contents/PlugIns/AsyaDriveFileProvider.appex

[ ! -e "$app" ] || {
    echo "$app is there already" >&2
    exit 1
}
clear_up() {
    pluginkit -r "$extension" 2>/dev/null || true
    rm -rf "$app" "$app.entitlements"
}
trap clear_up EXIT

(cd "$root" && cargo build --locked -p asya-drive-file-provider --example trial)
mkdir -p "$contents/MacOS" "$contents/PlugIns"
target=$(cd "$root" && cargo metadata --format-version 1 --no-deps --locked | plutil -extract target_directory raw -o - -)
cp "$target/debug/examples/trial" "$contents/MacOS/asya-drived"
# As in the real app the daemon is not the app's own program: signing the app signs that one anew, and the extension
# would not know the daemon again.
echo 'int main(void) { return 0; }' | xcrun cc -x c -o "$contents/MacOS/trial" -
cat > "$contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key><string>trial</string>
	<key>CFBundleIdentifier</key><string>io.github.dogusp.AsyaDrive</string>
	<key>CFBundleName</key><string>Asya Drive Trial</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>0.0.1</string>
	<key>CFBundleVersion</key><string>1</string>
	<key>LSMinimumSystemVersion</key><string>13.0</string>
	<key>LSUIElement</key><true/>
</dict>
</plist>
PLIST
"$here/build.sh" extension "$contents/PlugIns" 0.0.1
"$here/build.sh" sign "$app" "${1:--}" "${2-}"
codesign --force --sign "${1:--}" --entitlements "$app.entitlements" "$app"
codesign --verify --strict --deep "$app"

/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app"
pluginkit -a "$extension"
echo "What macOS knows of the extension (nothing: it does not take the signature):"
pluginkit -m -v -i io.github.dogusp.AsyaDrive.FileProvider || true
"$contents/MacOS/asya-drived"
