#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Collects the files of a release from what the package jobs built, and writes one list of checksums.
#
# Usage: packaging/collect.sh PACKAGES SOURCES RELEASE
#   PACKAGES  the folders of the package jobs; each folder with packages holds the SHA256SUMS its job wrote
#   SOURCES   the source archives, *.tar.xz and *.tar.gz
#   RELEASE   where the files go; must not exist yet
#
# GitHub puts a dot in the place of a `~` in the name of a file of a release: they get that name here, so that the
# list names what people download.
#
# Every file is checked against the list of its job. The debug packages stay out.
set -euo pipefail

[ $# -eq 3 ] || { echo "usage: $0 PACKAGES SOURCES RELEASE" >&2; exit 2; }
packages=$1 sources=$2 release=$3

mkdir "$release"
cp "$sources"/*.tar.xz "$release/"
find "$sources" -maxdepth 1 -type f -name '*.tar.gz' -exec cp {} "$release/" \;

lists=$(find "$packages" -type f -name SHA256SUMS | sort)
[ -n "$lists" ] || { echo "collect.sh: no SHA256SUMS in $packages" >&2; exit 1; }
while IFS= read -r list; do
    (cd "$(dirname "$list")" && sha256sum --check --strict --quiet SHA256SUMS)
done <<< "$lists"

files=$(find "$packages" -type f \
    \( -name '*.rpm' -o -name '*.deb' -o -name '*.exe' -o -name '*.dmg' \
    -o -name '*.flatpak' -o -name '*.AppImage' -o -name '*.AppImage.zsync' \) \
    -not -name '*debuginfo*' -not -name '*debugsource*' -not -name '*dbgsym*' | sort)
[ -n "$files" ] || { echo "collect.sh: no package in $packages" >&2; exit 1; }
while IFS= read -r file; do
    name=$(basename "$file")
    # A file no list names was never checked.
    awk -v name="$name" '{ sub(/^[^ ]+ [ *](\.\/)?/, ""); if ($0 == name) found = 1 } END { exit !found }' \
        "$(dirname "$file")/SHA256SUMS" || { echo "collect.sh: no checksum for $name" >&2; exit 1; }
    name=${name//\~/.}
    [ ! -e "$release/$name" ] || { echo "collect.sh: two files are called $name" >&2; exit 1; }
    cp "$file" "$release/$name"
done <<< "$files"

cd "$release"
sha256sum -- * > SHA256SUMS
cat SHA256SUMS
