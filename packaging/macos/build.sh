#!/bin/bash
# Builds the disk image for macOS, for both kinds of Mac in one, on a Mac with Xcode's command line tools, Python and Rust.
#
#   packaging/macos/build.sh lay-out <folder>
#   packaging/macos/build.sh pack [--older] <app.tar of the first> <folder>
#
# <folder> must not exist. The first builds everything and leaves app.tar, the app without our signature. The second signs it
# and leaves asya-drive-<version>-universal.dmg and SHA256SUMS; with --older also older/, the same app as version 0.0.1 with one
# file more, for test.sh to put the new one over. They are two so that a certificate is never where cargo runs other people's code.
#
# For the first:
#   QT, QMAKE       Qt for both processors and its qmake (.github/ports/qt.sh programs)
#   FILE_PROVIDER   yes or no: whether the extension for files on demand is in the app. Without it, no: nothing uses the
#                   extension yet, and whether macOS takes it without a certificate is not known (docs/ARCHITECTURE.md §7, §9)
# For the second:
#   IDENTITY        the name of a "Developer ID Application" certificate in the keychain; without it the app is signed
#                   "ad hoc", without a certificate, and the user allows it once in System Settings
#   TEAM            the certificate's team; needed with IDENTITY
#   NOTARY_KEY, NOTARY_KEY_ID, NOTARY_ISSUER
#                   a key of App Store Connect (a .p8 file), its id and its issuer: with all three and IDENTITY, Apple
#                   checks the app and the image, and macOS then opens them without a warning
#
# macdeployqt, Qt's own tool, lays out the app. Everything is signed here, from the inside out. Nothing is published.
# macOS has bash 3.2.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
usage() { echo "error: see the top of $0" >&2; exit 2; }
what=${1:-} older=0 packed=''
case $what in
  lay-out)
    [[ $# == 2 ]] || usage
    out=$2
    ;;
  pack)
    shift
    if [[ ${1:-} == --older ]]; then older=1; shift; fi
    [[ $# == 2 ]] || usage
    packed=$1 out=$2
    ;;
  *) usage ;;
esac
[[ ! -e $out ]] || { echo "error: $out exists already" >&2; exit 1; }
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$out/work
app="$work/image/Asya Drive.app"
contents=$app/Contents
mkdir -p "$work/image"

# `label <version> <numbers>`: what macOS says of the app. Apple takes numbers only.
label() {
  plutil -replace CFBundleShortVersionString -string "$1" "$contents/Info.plist"
  plutil -replace CFBundleVersion -string "$2" "$contents/Info.plist"
  plutil -lint -s "$contents/Info.plist"
}

lay_out() {
  : "${QT:?}" "${QMAKE:?}"
  local file_provider=${FILE_PROVIDER:-no} python=${PYTHON:-python3}
  local version numbers released name value target part missing
  case $file_provider in yes | no) ;; *) echo "error: FILE_PROVIDER is yes or no" >&2; exit 1 ;; esac
  cd "$root"
  mkdir -p "$contents/MacOS" "$contents/Resources" "$work/sources"

  version='' numbers='' released=''
  while IFS='=' read -r name value; do
    case $name in
      version) version=$value ;;
      numbers) numbers=$value ;;
      released) released=$value ;;
    esac
  done < <("$python" -I packaging/bundle.py version)
  [[ -n $version && -n $numbers ]] || { echo "error: no version" >&2; exit 1; }
  # Built in: Settings > About and `asya-drive-cli new-version` say by it how a newer version is installed (docs/DESIGN.md §21).
  export ASYA_DRIVE_INSTALL_KIND=macos ASYA_DRIVE_RELEASED=$released
  # Qt 6.12's oldest.
  export MACOSX_DEPLOYMENT_TARGET=14.4

  echo "== licences"
  # First, as it takes a minute and the rest half an hour.
  .github/ports/qt.sh sources "$work/sources"
  "$python" -I packaging/bundle.py licences macos "$QT" "$work/sources" "$contents/Resources/licences"

  echo "== the programs"
  # No path of this machine in them, and room for the places of the libraries that macdeployqt writes into them.
  export RUSTFLAGS="-C link-arg=-Wl,-headerpad_max_install_names --remap-path-prefix=$root=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"
  export CARGO_TARGET_DIR=$root/target
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --locked --target "$target" --package asya-drived --package asya-drive --package asya-drive-cli
  done
  for name in asya-drive asya-drived asya-drive-cli; do
    lipo -create "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/$name" "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/$name" \
      -output "$contents/MacOS/$name"
  done

  echo "== the app"
  cp "$here/Info.plist" "$contents/Info.plist"
  cp "$here/asya-drive.icns" "$contents/Resources/"
  label "$version" "$numbers"
  # It copies, and corrects the places the libraries look for each other.
  "$QT/bin/macdeployqt" "$app" -qmldir="$root/app/qml" -verbose=1 -no-codesign
  # The window uses no network and no database.
  rm -rf "$contents/PlugIns/tls" "$contents/PlugIns/networkinformation" "$contents/PlugIns/sqldrivers"
  if [[ $file_provider == yes ]]; then
    mkdir -p "$contents/PlugIns"
    macos/file-provider/build.sh extension "$contents/PlugIns" "$numbers"
  fi

  # A part that is missing gives no error before it is needed.
  missing=0
  for part in Frameworks/QtCore.framework Frameworks/QtQuick.framework PlugIns/platforms/libqcocoa.dylib \
    Resources/asya-drive.icns Resources/qml/QtQuick/qmldir Resources/qml/QtQuick/{Effects,Layouts,Shapes,Templates}/qmldir \
    Resources/licences/{LICENSE,ADDITIONAL-PERMISSION,THIRD-PARTY-LICENSES,SOURCES}.txt Resources/licences/Qt/LGPL-3.0-only.txt; do
    [[ -e $contents/$part ]] || { echo "error: $part is not in the app" >&2; missing=1; }
  done
  for name in asya-drive asya-drived asya-drive-cli; do
    # One at a time: the lipo of newer tools takes no second one.
    for arch in arm64 x86_64; do
      lipo "$contents/MacOS/$name" -verify_arch "$arch" || { echo "error: $name is not for $arch" >&2; missing=1; }
    done
    # otool names the file itself above each part, and that one is in this machine's folders.
    if otool -L -l "$contents/MacOS/$name" | grep -vF "$contents/MacOS/$name (" | grep -F -e "$HOME/" -e "$QT/"; then
      echo "error: $name looks for libraries in this machine's folders" >&2
      missing=1
    fi
  done
  ((missing == 0)) || { find "$app" -type f | sort; exit 1; }
  tar -cf "$out/app.tar" -C "$work/image" "Asya Drive.app"
}

# `sign <file or bundle> [<more options of codesign>]`: in the hardened runtime, with Apple's time when there is a certificate.
sign() {
  local what=$1
  shift
  if [[ $identity != - ]]; then set -- --timestamp "$@"; fi
  codesign --force --options runtime --sign "$identity" "$@" "$what"
}

# Signs the app from the inside out, as Apple asks: what is signed holds the signatures of what is in it.
sign_app() {
  local framework rights=$work/window.entitlements
  find "$contents/Frameworks" "$contents/PlugIns" "$contents/Resources/qml" -type f -name '*.dylib' -print0 > "$work/libraries"
  while IFS= read -r -d '' framework; do sign "$framework"; done < "$work/libraries"
  for framework in "$contents"/Frameworks/*.framework; do sign "$framework/Versions/A"; done
  rm -f "$rights"
  if [[ -d $contents/PlugIns/AsyaDriveFileProvider.appex ]]; then
    # It signs the daemon and the extension, each of which has to know the other, and leaves the rights they share with the window.
    "$root/macos/file-provider/build.sh" sign "$app" "$identity" "$team"
    mv "$app.entitlements" "$rights"
  else
    sign "$contents/MacOS/asya-drived" --identifier io.github.dogusp.AsyaDrive.daemon
    plutil -create xml1 "$rights"
  fi
  if [[ $identity == - ]]; then
    # The hardened runtime lets a program load only libraries of Apple and of its own team, and a signature without a certificate has
    # no team: the window could not load Qt. With a certificate it needs no exception.
    /usr/libexec/PlistBuddy -c 'Add :com.apple.security.cs.disable-library-validation bool true' "$rights"
  fi
  plutil -lint -s "$rights"
  sign "$contents/MacOS/asya-drive-cli" --identifier io.github.dogusp.AsyaDrive.cli
  # The window is the app's own program and is signed with it.
  sign "$app" --entitlements "$rights"
  codesign --verify --deep --strict --verbose=2 "$app"
}

# Has Apple check a file, and fails with Apple's reasons when it says no.
notarise() {
  local answer=$work/notary.json id
  xcrun notarytool submit "$1" --key "$notary" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" \
    --wait --timeout 1h --output-format json > "$answer" || { cat "$answer" >&2; exit 1; }
  if [[ $(plutil -extract status raw -o - "$answer") != Accepted ]]; then
    cat "$answer" >&2
    id=$(plutil -extract id raw -o - "$answer")
    xcrun notarytool log "$id" --key "$notary" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >&2
    exit 1
  fi
}

# `image <version> <file>`
image() {
  # Dragging one onto the other installs it.
  [[ -L $work/image/Applications ]] || ln -s /Applications "$work/image/Applications"
  if [[ -z $notary ]]; then cp "$here/first-start.txt" "$work/image/Read me first.txt"; fi
  hdiutil create -volname "Asya Drive $1" -srcfolder "$work/image" -fs HFS+ -format ULFO "$2"
}

pack() {
  local version file
  if [[ $identity != - && -z $team ]]; then echo "error: IDENTITY needs TEAM" >&2; exit 1; fi
  if [[ -n $notary ]]; then
    [[ $identity != - ]] || { echo "error: Apple checks only what is signed with a certificate (IDENTITY)" >&2; exit 1; }
    : "${NOTARY_KEY_ID:?}" "${NOTARY_ISSUER:?}"
  fi
  tar -xf "$packed" -C "$work/image"
  version=$(plutil -extract CFBundleShortVersionString raw -o - "$contents/Info.plist")

  echo "== signatures"
  sign_app
  if [[ -n $notary ]]; then
    echo "== Apple's check of the app"
    # The app gets the answer too, so that it opens without a network after it was dragged out of the image.
    ditto -c -k --keepParent "$app" "$work/app.zip"
    notarise "$work/app.zip"
    xcrun stapler staple "$app"
  fi
  echo "== the image"
  file=$out/asya-drive-$version-universal.dmg
  image "$version" "$file"
  if [[ $identity != - ]]; then codesign --sign "$identity" --timestamp "$file"; fi
  if [[ -n $notary ]]; then
    echo "== Apple's check of the image"
    notarise "$file"
    xcrun stapler staple "$file"
  fi
  (cd "$out" && shasum -a 256 -- *.dmg > SHA256SUMS && cat SHA256SUMS)

  if ((older)); then
    echo "== the older one, for the test"
    mkdir -p "$out/older"
    # Apple's answer, if there was one, is for the other one.
    rm -f "$contents/CodeResources"
    label 0.0.1 0.0.1
    echo old > "$contents/Resources/old.txt"
    sign_app
    image 0.0.1 "$out/older/asya-drive-0.0.1-universal.dmg"
  fi
}

identity=${IDENTITY:--} team=${TEAM:-} notary=${NOTARY_KEY:-}
if [[ $what == pack ]]; then pack; else lay_out; fi
rm -r "${work:?}"
