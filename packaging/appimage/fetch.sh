#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Fetches every file of a list, `<SHA-256> <address> <file>` a line, into a folder, and checks each one.
#
# Usage: packaging/appimage/fetch.sh LIST FOLDER
set -euo pipefail

list=${1:?usage: $0 LIST FOLDER} folder=${2:?usage: $0 LIST FOLDER}
while read -r checksum address file; do
    if [[ -z $checksum || $checksum == '#'* ]]; then continue; fi
    mkdir -p "$(dirname "$folder/$file")"
    curl --proto '=https' --proto-redir '=https' --tlsv1.2 --retry 3 -fsSL -o "$folder/$file" "$address"
    echo "$checksum  $folder/$file" | sha256sum --check --strict --quiet
done < "$list"
