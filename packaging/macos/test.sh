#!/bin/bash
# Installs, starts, updates and removes Asya Drive on a Mac, as the guide says, and looks that no file of the user's was touched.
#
#   packaging/macos/test.sh <folder of build.sh --older> <folder for logs>
#
# It uses the user's own folders, so it runs only on a machine that is thrown away afterwards, with
# ASYA_DRIVE_THROWAWAY_MACHINE=yes. It refuses one where Asya Drive is already. It has no account: with one, by hand
# (packaging/README.md, "To be tried"). macOS asks about a downloaded program because the browser marks it; nothing marks it here, so
# that question is not part of this test. macOS has bash 3.2.
set -euo pipefail

[[ ${ASYA_DRIVE_THROWAWAY_MACHINE:-} == yes ]] || { echo "error: see the top of $0" >&2; exit 2; }
packages=$(cd "$1" && pwd)
mkdir -p "$2"
kept=$(cd "$2" && pwd)
app='/Applications/Asya Drive.app'
programs=$app/Contents/MacOS
data="$HOME/Library/Application Support/Asya Drive"
agent="$HOME/Library/LaunchAgents/io.github.dogusp.AsyaDrive.daemon.plist"
image=$(echo "$packages"/asya-drive-*-universal.dmg)
older=$(echo "$packages"/older/asya-drive-*-universal.dmg)

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }
# `within <seconds> <what is waited for> <command...>`
within() {
  local seconds=$1 what=$2 count
  shift 2
  for ((count = 0; count < seconds; count++)); do
    if "$@"; then return 0; fi
    sleep 1
  done
  fail "after $seconds seconds not yet: $what"
}
runs() { pgrep -x "$1" > /dev/null; }
ended() { ! pgrep -x "$1" > /dev/null; }
# The number of the service itself, not of the process that starts it again after an error.
service() { pgrep -f "^$programs/asya-drived --watched" || true; }
is_another() { local now; now=$(service); [[ -n $now && $now != "$1" ]]; }
# Not through a pipe, which would stay open if the service it starts got a hold of it.
cli() { "$programs/asya-drive-cli" "$@" > "$kept/answer.txt"; cat "$kept/answer.txt"; }
version_there() { plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist"; }
# As Finder does it: the old app goes whole, and the new one comes in its place.
put() {
  local mount
  mount=$(mktemp -d)
  hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$1"
  [[ $(readlink "$mount/Applications") == /Applications ]] || fail "the image has no way to Applications"
  rm -rf "$app"
  ditto "$mount/Asya Drive.app" "$app"
  hdiutil detach "$mount"
  codesign --verify --deep --strict --verbose=2 "$app"
}
files_of_the_user() { find "$HOME/OneDrive - Test" "$HOME/Documents/asya-drive-test" -type f -exec shasum -a 256 {} + | sort; }
untouched() { files_of_the_user | diff "$kept/files.txt" - || fail "a file of the user's is not as it was"; }
# The service may run by now, and macOS takes the app for running then: it only tells the service, which has to open the window.
start_window() {
  open -a "$app" 2>&1 | tee -a "$kept/open.txt"
  within 60 "the window" runs asya-drive
  # One that can't load Qt or its page ends at once.
  sleep 10
  runs asya-drive || fail "the window ended by itself"
}
close_window() {
  pkill -x asya-drive
  within 30 "the window is closed" ended asya-drive
}
quit() {
  cli quit
  within 60 "the service has ended" ended asya-drived
}

[[ ! -e $data && ! -e $app && ! -e $agent ]] || fail "Asya Drive is here already"
(cd "$packages" && shasum -a 256 --check SHA256SUMS)
mkdir -p "$HOME/OneDrive - Test/Photos" "$HOME/Documents/asya-drive-test"
echo mine > "$HOME/OneDrive - Test/Photos/one.txt"
echo mine > "$HOME/Documents/asya-drive-test/two.txt"
files_of_the_user > "$kept/files.txt"

say "installs the older version"
put "$older"
[[ $(version_there) == 0.0.1 && -s $app/Contents/Resources/old.txt ]] || fail "this is not the older one"
for name in asya-drive asya-drived asya-drive-cli; do
  for arch in arm64 x86_64; do lipo "$programs/$name" -verify_arch "$arch"; done
  codesign --display --verbose=2 "$programs/$name" > "$kept/signature-$name.txt" 2>&1
done
# What a user is told of it. Without a paid certificate the right answer is "rejected".
spctl --assess --type execute --verbose "$app" 2>&1 | tee "$kept/gatekeeper.txt" || true

# Nothing of the machine that built it.
unset QT QMAKE
say "the service and the command line work"
cli --version
cli accounts
runs asya-drived || fail "the service was not started"

say "the service comes back after a crash, and not after Quit"
crashed=$(service)
[[ -n $crashed ]] || fail "nothing watches over the service"
kill -9 "$crashed"
within 30 "the service is there again" is_another "$crashed"
cli accounts
quit
# Longer than the first wait.
sleep 10
ended asya-drived || fail "it came back after Quit"
cli accounts

say "the window works"
start_window
vmmap "$(pgrep -x asya-drive)" > "$kept/libraries.txt" 2> /dev/null || true
if grep 'QtCore' "$kept/libraries.txt" | grep -v -F "$app"; then fail "it uses another Qt"; fi

say "is updated: quit, replaced, started"
mkdir -p "$data"
echo mine > "$data/asya-drive-test.txt"
close_window
quit
put "$image"
[[ $(version_there) != 0.0.1 && ! -e $app/Contents/Resources/old.txt ]] || fail "it is still the older one"
# Without the extension no file on demand can be shown.
extension=$app/Contents/PlugIns/AsyaDriveFileProvider.appex
[[ $(plutil -extract CFBundleShortVersionString raw -o - "$extension/Contents/Info.plist") == $(version_there) ]] || fail "it has another version's extension"
codesign --verify --strict "$extension"
cli accounts
start_window
[[ $(cat "$data/asya-drive-test.txt") == mine ]] || fail "the user's data changed"
untouched

say "is removed as the guide says: accounts and files stay"
close_window
cli before-removal --yes
within 30 "the service has ended" ended asya-drived
rm -rf "$app"
if [[ -e $agent ]]; then fail "it would be started at login, which nobody asked for"; fi
[[ $(cat "$data/asya-drive-test.txt") == mine ]] || fail "the user's data is gone"
untouched
rm -r "${data:?}" "${HOME:?}/OneDrive - Test" "${HOME:?}/Documents/asya-drive-test"
echo "nothing runs, and no file is gone"
