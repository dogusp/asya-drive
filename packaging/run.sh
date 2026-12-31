#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds, checks and tests Asya Drive's packages, each in containers of its own distribution. CI
# (.github/workflows/packages.yml) runs this same script. It installs nothing on this machine,
# needs no root, and signs, uploads and publishes nothing.
#
# Usage: packaging/run.sh --out DIR [--commit REV] [--jobs N] [--no-test] TARGET...
#
#   TARGET      fedora, opensuse, debian13, ubuntu26.04, flatpak or appimage
#   --out       where sources and packages go; DIR/TARGET must not exist yet
#   --commit    the commit to package (default HEAD): uncommitted changes are never packaged
#   --jobs      how many compilers run at once (default 4)
#   --no-test   build and check the packages, without installing them in a container
#
# DIR/sources holds what `package.py sources` made and is used again when it is there; DIR/TARGET
# holds the packages and SHA256SUMS. Needs podman, git, python3, cargo, xz and setsid. Exit
# status: 0 everything passed.
#
# However it ends, by Ctrl+C or killed too, its containers end with it (README.md, "Stopping it").
#
# ASYA_DRIVE_TEST_SCREEN=visible shows the window the tests of the installed packages open on this
# desktop (README.md, "On your screen"); not set, it stays hidden. Any other value, or no such
# desktop, is an error.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="" commit=HEAD jobs=4 test=yes
targets=()
while [ $# -gt 0 ]; do
    case "$1" in
        --out | --commit | --jobs)
            [ $# -ge 2 ] || { echo "run.sh: $1 needs a value" >&2; exit 2; }
            case "$1" in
                --out) out="$2" ;;
                --commit) commit="$2" ;;
                --jobs) jobs="$2" ;;
            esac
            shift 2
            ;;
        --no-test) test=no; shift ;;
        fedora | opensuse | debian13 | ubuntu26.04 | flatpak | appimage) targets+=("$1"); shift ;;
        *) echo "run.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
done
[ ${#targets[@]} -gt 0 ] || { echo "run.sh: name at least one target" >&2; exit 2; }
[ -n "$out" ] || { echo "run.sh: --out is needed" >&2; exit 2; }

die() {
    echo "run.sh: $*" >&2
    exit 2
}

# Where the window shows, from ASYA_DRIVE_TEST_SCREEN: `screen` is what a container gets for it.
# Visible, that is the desktop's Wayland socket and nothing else of the session; `screen_env` alone
# is for a command in a container that has it already.
screen=()
screen_env=()
read_screen() {
    [ -n "${ASYA_DRIVE_TEST_SCREEN+set}" ] || return 0
    [ "$ASYA_DRIVE_TEST_SCREEN" = visible ] ||
        die "ASYA_DRIVE_TEST_SCREEN is '$ASYA_DRIVE_TEST_SCREEN': set it to 'visible' to show the" \
            "window on this desktop, or unset it to keep it hidden"
    [ -n "${WAYLAND_DISPLAY:-}" ] ||
        die "ASYA_DRIVE_TEST_SCREEN=visible needs a Wayland desktop, and WAYLAND_DISPLAY is not set"
    local socket=$WAYLAND_DISPLAY inside=/opt/asya-drive/display/wayland-0
    case "$socket" in
        /*) ;;
        *)
            [ -n "${XDG_RUNTIME_DIR:-}" ] ||
                die "ASYA_DRIVE_TEST_SCREEN=visible: XDG_RUNTIME_DIR, where $socket is, is not set"
            socket=$XDG_RUNTIME_DIR/$socket
            ;;
    esac
    [ -S "$socket" ] || die "ASYA_DRIVE_TEST_SCREEN=visible: no Wayland socket at $socket"
    case "$socket" in
        *:*) die "WAYLAND_DISPLAY: podman cannot mount a path that holds ':': $socket" ;;
    esac
    screen_env=(--env ASYA_DRIVE_TEST_SCREEN=visible --env "ASYA_DRIVE_DESKTOP_DISPLAY=$inside")
    screen=("${screen_env[@]}" --volume "$socket:$inside:ro")
}
read_screen

mkdir -p "$out"
out="$(cd "$out" && pwd)"

base_image() {
    case "$1" in
        # The numbered release, bumped with CI's fedora job.
        fedora | flatpak) echo registry.fedoraproject.org/fedora:45 ;;
        opensuse) echo registry.opensuse.org/opensuse/tumbleweed:latest ;;
        debian13) echo docker.io/library/debian:trixie ;;
        ubuntu26.04) echo docker.io/library/ubuntu:26.04 ;;
        # Rocky Linux 9, by its content: what the AppImage carries of it is what was looked at.
        appimage) echo docker.io/rockylinux/rockylinux@sha256:7b2eba7b6bf1c5c93f343c5f03a582e4e32ffd7c19187010c6aa2a848bce295a ;;
    esac
}

# --- containers and signals --------------------------------------------------------------------

# The longest a container may live, in seconds, before podman kills it: the last resort, for when
# nothing is left that could remove it. A first build, with the Flatpak's runtime to download and
# every crate to compile, takes far less than six hours on a slow machine, the tests minutes.
build_timeout=21600
test_timeout=1800

# Every container this run may start, by its name, so that it can be removed whoever started it
# and however far that got.
build_container() { echo "asya-drive-package-build-$1-$$"; }
test_container() { echo "asya-drive-package-test-$1-$$"; }
containers=()
for target in "${targets[@]}"; do
    containers+=("$(build_container "$target")" "$(test_container "$target")")
done

# With their volumes: the Flatpak's holds the runtime, gigabytes of it.
remove_containers() {
    podman rm --force --ignore --volumes --time 5 "${containers[@]}" >/dev/null 2>&1 || true
}

# The podman command that runs now, and the same for the watcher below, in a file.
job=""
watcher=""
work="$(mktemp -d "${TMPDIR:-/tmp}/asya-drive-packages-run.XXXXXX")"
# shellcheck disable=SC2329  # invoked by the EXIT trap below
cleanup() {
    # A second Ctrl+C does not cut this short.
    trap '' HUP INT TERM
    local tries=0
    if [ -n "$job" ]; then
        kill -TERM "$job" 2>/dev/null || true
        # Again and again until the podman that runs is gone: one told to end while it was still
        # making its container may leave it behind.
        while kill -0 "$job" 2>/dev/null; do
            remove_containers
            [ "$tries" -lt 50 ] || kill -KILL "$job" 2>/dev/null || true
            tries=$((tries + 1))
            sleep 0.2
        done
        wait "$job" 2>/dev/null || true
    fi
    remove_containers
    [ -z "$watcher" ] || kill "$watcher" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM

# When this script is killed no trap runs: a process in a session of its own sees it gone, tells
# the podman command that runs to end, as the building of an image, and removes the containers.
# (The kernel's own signal for a parent's death does not do it: SELinux takes it from podman.)
# shellcheck disable=SC2016  # expanded by the shell it starts
setsid bash -c '
    run=$1 work=$2
    shift 2
    while kill -0 "$run" 2>/dev/null; do sleep 1; done
    job=$(cat "$work/job")
    # Still that command, and not another program that got its number.
    if [ -n "$job" ] && grep -q podman "/proc/$job/cmdline"; then
        kill -TERM "$job"
    fi
    for _ in 1 2 3; do
        podman rm --force --ignore --volumes --time 5 "$@"
        sleep 2
    done
    rm -rf "$work"' asya-drive-package-watcher "$$" "$work" "${containers[@]}" \
    </dev/null >/dev/null 2>&1 &
watcher=$!

# Runs a podman command in the background and waits for it: bash runs a trap only after the
# foreground command ends, so one in the foreground would hold Ctrl+C back until it finished.
supervise() {
    local status=0
    "$@" &
    job=$!
    echo "$job" >"$work/job"
    wait "$job" || status=$?
    job=""
    : >"$work/job"
    return "$status"
}

# The mounted folders are read as they are, not relabelled for SELinux.
options=(--security-opt label=disable --env "JOBS=$jobs")

sources="$out/sources"
[ -d "$sources" ] || supervise python3 -I "$here/package.py" sources --out "$sources" --commit "$commit"

installed_test() {
    local target="$1" kind="$2" image="localhost/asya-drive-package-test-$1" container
    container="$(test_container "$target")"
    supervise podman build --pull=newer --quiet --tag "$image" \
        --build-arg "BASE=$(base_image "$target")" \
        --file "$here/containers/test-$kind.Containerfile" "$here/containers"
    # The desktop's socket belongs to this user, so a visible run maps them to the container's
    # test user; root in the container still does the rest.
    local user=()
    [ ${#screen[@]} -eq 0 ] || user=("--userns=keep-id:uid=1001,gid=1001" --user root)
    # SYS_PTRACE: the daemon hides itself (it is not dumpable), and the checks, as the container's
    # root, look at which file it runs.
    supervise podman run --detach --name "$container" --systemd=always \
        --timeout "$test_timeout" "${options[@]}" \
        --cap-add=SYS_PTRACE "${user[@]}" "${screen[@]}" \
        --volume "$out/$target:/packages:ro" --volume "$here/tests:/tests:ro" "$image" >/dev/null
    # Asked again until systemd has made its socket; "degraded" is a container's normal state.
    # shellcheck disable=SC2016 # expanded by the container's shell
    supervise podman exec "$container" timeout 120 sh -c \
        'until [ -S /run/systemd/private ]; do sleep 0.2; done; systemctl is-system-running --wait' \
        || true
    supervise podman exec --env ASYA_DRIVE_PACKAGE_TESTS=1 \
        --env "ASYA_DRIVE_VERSION=$(cat "$sources/VERSION")" "${screen_env[@]}" \
        "$container" python3 -I /tests/installed_checks.py
    remove_containers
}

# The AppImage on another distribution than it was built on, as a user starts it: nothing is installed.
# Privileged: an AppImage mounts itself.
appimage_test() {
    local image=localhost/asya-drive-package-test-appimage user=()
    supervise podman build --pull=newer --quiet --tag "$image" --build-arg "BASE=$(base_image debian13)" \
        --file "$here/containers/test-appimage.Containerfile" "$here/containers"
    [ ${#screen[@]} -eq 0 ] || user=("--userns=keep-id:uid=1001,gid=1001" --user root)
    supervise podman run --rm --name "$(test_container appimage)" --timeout "$test_timeout" \
        "${options[@]}" --privileged "${user[@]}" "${screen[@]}" \
        --volume "$out/appimage:/packages:ro" --volume "$here/tests:/tests:ro" "$image" \
        python3 -I /tests/appimage_checks.py "$(cat "$sources/VERSION")"
}

for target in "${targets[@]}"; do
    echo "== $target"
    mkdir "$out/$target"
    case "$target" in
        fedora | opensuse) kind=rpm context="$sources" ;;
        debian13 | ubuntu26.04) kind=deb context="$sources" ;;
        flatpak) kind=flatpak context="$here/containers" ;;
        appimage) kind=appimage context="$here/appimage" ;;
    esac
    image="localhost/asya-drive-package-build-$target"
    supervise podman build --pull=newer --tag "$image" --build-arg "BASE=$(base_image "$target")" \
        --build-arg "SYSTEM=$target" --ignorefile "$here/containers/build.containerignore" \
        --file "$here/containers/$kind.Containerfile" "$context"
    run=(podman run --rm --name "$(build_container "$target")" --timeout "$build_timeout"
        "${options[@]}" --env "SYSTEM=$target"
        --volume "$sources:/sources:ro" --volume "$here:/packaging:ro"
        --volume "$out/$target:/out")
    if [ "$kind" = flatpak ]; then
        # flatpak-builder makes a sandbox of its own inside the container (bubblewrap), which
        # needs the container's own confinement lifted; it still runs as this user, not as root.
        # The runtime comes from Flathub, so this one has a network; the build in the sandbox
        # has none. The home folder is a volume of its own, removed with the container: the runtime
        # is tens of thousands of small files, which a container's layered file system writes
        # many times slower.
        user=()
        [ ${#screen[@]} -eq 0 ] || user=("--userns=keep-id:uid=1000,gid=1000" --user root)
        supervise "${run[@]}" --privileged --volume /home/builder "${user[@]}" "${screen[@]}" \
            "$image" bash /packaging/containers/build-flatpak.sh
    else
        supervise "${run[@]}" --network=none "$image" bash "/packaging/containers/build-$kind.sh"
        if [ "$test" = no ]; then
            :
        elif [ "$kind" = appimage ]; then
            appimage_test
        else
            installed_test "$target" "$kind"
        fi
    fi
    sums="$(cd "$out/$target" && find . -maxdepth 1 -type f -printf '%P\0' \
        | LC_ALL=C sort -z | xargs -0 sha256sum)"
    printf '%s\n' "$sums" > "$out/$target/SHA256SUMS"
done
echo "packages in $out"
