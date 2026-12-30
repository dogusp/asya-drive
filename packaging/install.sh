#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Installs what build-programs.sh built, and the files around it, under DESTDIR/PREFIX. Used by
# every package build; each native package then takes its own files from there.
#
# Usage: packaging/install.sh DESTDIR PREFIX [native|flatpak]
#
# native:  the systemd user unit and the activation file that names it.
# flatpak: no unit (a sandbox has no systemd of its own); the activation file without
#          SystemdService=, which Flatpak exports so that the host's bus starts the daemon in the
#          sandbox; the licences.
set -eu

[ $# -ge 2 ] || { echo "usage: packaging/install.sh DESTDIR PREFIX [native|flatpak]" >&2; exit 2; }
root="$1$2"
prefix="$2"
mode="${3:-native}"
target="${CARGO_TARGET_DIR:-target}/release"
id=io.github.dogusp.AsyaDrive

install -D -m 0755 "$target/asya-drived" "$root/bin/asya-drived"
install -D -m 0755 "$target/asya-drive" "$root/bin/asya-drive"
install -D -m 0755 "$target/asya-drive-cli" "$root/bin/asya-drive-cli"

install -D -m 0644 "packaging/desktop/$id.desktop" "$root/share/applications/$id.desktop"
install -D -m 0644 "packaging/metainfo/$id.metainfo.xml" "$root/share/metainfo/$id.metainfo.xml"
install -D -m 0644 "packaging/icons/$id.svg" "$root/share/icons/hicolor/scalable/apps/$id.svg"
install -D -m 0644 "packaging/icons/$id-symbolic.svg" \
    "$root/share/icons/hicolor/symbolic/apps/$id-symbolic.svg"
# The tray's icons, one for each state; without them a tray shows a grey stand-in.
for icon in "crates/desktop/icons/$id"-tray-*-symbolic.svg; do
    install -D -m 0644 "$icon" "$root/share/icons/hicolor/symbolic/apps/$(basename "$icon")"
done

activation="$root/share/dbus-1/services/$id.Daemon.service"
case "$mode" in
    native)
        install -D -m 0644 packaging/systemd/asya-drived.service \
            "$root/lib/systemd/user/asya-drived.service"
        install -D -m 0644 "packaging/dbus/$id.Daemon.service" "$activation"
        # What mounts the folders of files on demand. The units name it by this path.
        install -D -m 0755 "$target/asya-drive-mount" "$root/libexec/asya-drive-mount"
        install -D -m 0644 packaging/systemd/asya-drive-mount.service \
            "$root/lib/systemd/user/asya-drive-mount.service"
        install -D -m 0644 "packaging/dbus/$id.Mount.service" \
            "$root/share/dbus-1/services/$id.Mount.service"
        install -D -m 0644 packaging/man/asya-drive.1 "$root/share/man/man1/asya-drive.1"
        install -D -m 0644 packaging/man/asya-drived.1 "$root/share/man/man1/asya-drived.1"
        install -D -m 0644 packaging/man/asya-drive-cli.1 "$root/share/man/man1/asya-drive-cli.1"
        ;;
    flatpak)
        mkdir -p "$(dirname "$activation")"
        printf '[D-BUS Service]\nName=%s.Daemon\nExec=%s/bin/asya-drived\n' "$id" "$prefix" > "$activation"
        chmod 0644 "$activation"
        for file in LICENSE THIRD-PARTY-LICENSES; do
            install -D -m 0644 "$file" "$root/share/licenses/$id/$file"
        done
        ;;
    *)
        echo "install.sh: unknown mode: $mode" >&2
        exit 2
        ;;
esac
