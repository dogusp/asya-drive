#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds, tests and checks the packages of the add-ons for Dolphin and GNOME Files (file-managers/),
# each in a container of its own distribution. It installs nothing on this machine, needs no root,
# and signs, uploads and publishes nothing.
#
# Usage: packaging/file-managers.sh --out DIR [--commit REV] [--jobs N] TARGET...
#
#   TARGET      fedora, opensuse, debian13 or ubuntu26.04
#   --out       where sources and packages go; DIR/file-managers-TARGET must not exist yet
#   --commit    the commit to package (default HEAD): uncommitted changes are never packaged
#   --jobs      how many compilers run at once (default 4)
#
# DIR/sources is packaging/run.sh's: with the same DIR both package the same commit. Needs podman, git,
# python3, cargo and xz. Exit status: 0 everything passed.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="" commit=HEAD jobs=4
targets=()
while [ $# -gt 0 ]; do
    case "$1" in
        --out | --commit | --jobs)
            [ $# -ge 2 ] || { echo "file-managers.sh: $1 needs a value" >&2; exit 2; }
            case "$1" in
                --out) out="$2" ;;
                --commit) commit="$2" ;;
                --jobs) jobs="$2" ;;
            esac
            shift 2
            ;;
        fedora | opensuse | debian13 | ubuntu26.04) targets+=("$1"); shift ;;
        *) echo "file-managers.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
done
[ ${#targets[@]} -gt 0 ] || { echo "file-managers.sh: name at least one target" >&2; exit 2; }
[ -n "$out" ] || { echo "file-managers.sh: --out is needed" >&2; exit 2; }
mkdir -p "$out"
out="$(cd "$out" && pwd)"

# The same images as packaging/run.sh's.
base_image() {
    case "$1" in
        fedora) echo registry.fedoraproject.org/fedora:45 ;;
        opensuse) echo registry.opensuse.org/opensuse/tumbleweed:latest ;;
        debian13) echo docker.io/library/debian:trixie ;;
        ubuntu26.04) echo docker.io/library/ubuntu:26.04 ;;
    esac
}

# However it ends, its container ends with it; podman's own limit is the last resort.
container="asya-drive-file-managers-$$"
job=""
# shellcheck disable=SC2329  # invoked by the EXIT trap below
cleanup() {
    trap '' HUP INT TERM
    if [ -n "$job" ]; then
        kill -TERM "$job" 2>/dev/null || true
        wait "$job" 2>/dev/null || true
    fi
    podman rm --force --ignore --volumes --time 5 "$container" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM

# In the background and waited for: bash runs a trap only after a foreground command has ended.
supervise() {
    local status=0
    "$@" &
    job=$!
    wait "$job" || status=$?
    job=""
    return "$status"
}

sources="$out/sources"
[ -d "$sources" ] || supervise python3 -I "$here/package.py" sources --out "$sources" --commit "$commit"

for target in "${targets[@]}"; do
    echo "== add-ons for the file managers: $target"
    packages="$out/file-managers-$target"
    mkdir "$packages"
    case "$target" in
        fedora | opensuse) kind=rpm ;;
        debian13 | ubuntu26.04) kind=deb ;;
    esac
    image="localhost/asya-drive-file-managers-$target"
    supervise podman build --pull=newer --tag "$image" \
        --build-arg "BASE=$(base_image "$target")" --build-arg "SYSTEM=$target" \
        --ignorefile "$here/containers/build.containerignore" \
        --file "$here/containers/file-managers-$kind.Containerfile" "$sources"
    # The mounted folders are read as they are, not relabelled for SELinux.
    supervise podman run --rm --name "$container" --timeout 3600 --network=none \
        --security-opt label=disable --env "JOBS=$jobs" --env "SYSTEM=$target" \
        --volume "$sources:/sources:ro" --volume "$here:/packaging:ro" --volume "$packages:/out" \
        "$image" bash /packaging/containers/build-file-managers.sh
    sums="$(cd "$packages" && find . -maxdepth 1 -type f -printf '%P\0' \
        | LC_ALL=C sort -z | xargs -0 sha256sum)"
    printf '%s\n' "$sums" > "$packages/SHA256SUMS"
done
echo "packages in $out"
