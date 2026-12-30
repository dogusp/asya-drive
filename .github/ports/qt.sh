#!/bin/bash
# Fetches Qt, in Git's bash on Windows or on a Mac. Each archive is checked by its SHA-256 before it is unpacked.
#
#   .github/ports/qt.sh programs <folder>   Qt for this system, unpacked into <folder> (qt.txt)
#   .github/ports/qt.sh sources <folder>    the archives of its source, as they are (qt-sources.txt; also on Linux)
#
# In a job on GitHub the first one also sets QT and QMAKE and puts Qt's programs on the path for the steps after it.
# macOS has bash 3.2.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
what=${1:-}
mkdir -p "${2:?usage: $0 programs|sources <folder>}"
folder=$(cd "$2" && pwd)
system=$(uname -s)

checksum_of() {
  if command -v sha256sum > /dev/null; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d ' ' -f 1
}

# `fetch <checksum> <address> <file>`
fetch() {
  local seen
  # In the file's folder: curl is a program of Windows' own and may not know the paths of Git's bash.
  (cd "$(dirname "$3")" && curl --proto '=https' --proto-redir '=https' --tlsv1.2 --retry 3 -fsSL \
    -o "$(basename "$3")" "https://download.qt.io/$2")
  seen=$(checksum_of "$3")
  if [[ $seen != "$1" ]]; then
    echo "error: $2 has another checksum: $seen" >&2
    exit 1
  fi
}

programs() {
  local archives end='' place=$folder count=0 checksum address archive
  case $system in
    MINGW* | MSYS*) archives=windows_x86 end=.exe place=$(cygpath -m "$folder") ;;
    Darwin) archives=mac_x64 ;;
    *) echo "error: on Linux Qt comes from the distribution" >&2; exit 1 ;;
  esac
  archive=$folder/qt.7z
  while read -r checksum address; do
    if [[ $address != "$archives"/* ]]; then continue; fi
    fetch "$checksum" "online/qtsdkrepository/$address" "$archive"
    # macOS' own tar reads 7z, and keeps the links inside Qt's frameworks.
    if [[ $end == .exe ]]; then
      7z x -y -bso0 -bsp0 "-o$place" "$place/qt.7z"
    else
      tar -xf "$archive" -C "$folder"
    fi
    rm "$archive"
    count=$((count + 1))
  done < "$here/qt.txt"
  if [[ $count != 2 ]]; then
    echo "error: qt.txt has $count archives for this system, not 2" >&2
    exit 1
  fi
  "$folder/bin/qmake$end" -query
  if [[ -n ${GITHUB_ENV:-} ]]; then
    # The window's build finds Qt by it (app/build.rs), and Windows its libraries by the path.
    printf 'QT=%s\nQMAKE=%s\n' "$place" "$place/bin/qmake$end" >> "$GITHUB_ENV"
    echo "$place/bin" >> "$GITHUB_PATH"
  fi
}

sources() {
  local checksum address
  while read -r checksum address; do
    if [[ -z $checksum || $checksum == '#'* ]]; then continue; fi
    fetch "$checksum" "official_releases/$address" "$folder/$(basename "$address")"
  done < "$here/qt-sources.txt"
}

case $what in
  programs) programs ;;
  sources) sources ;;
  *) echo "usage: $0 programs|sources <folder>" >&2; exit 2 ;;
esac
