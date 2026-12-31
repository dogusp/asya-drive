#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the installed programs, offline, from the crates in vendor/. Every package build runs this
# one script (rpm/asya-drive.spec, debian/rules, the Flatpak manifest, containers/build-appimage.sh), so they all build the same
# way. Run in the top folder of an unpacked source tree. The compilers' flags come from the
# caller's environment (CFLAGS, CXXFLAGS, RUSTFLAGS): the distribution's hardening is kept.
# CARGO_TARGET_DIR and CARGO_BUILD_JOBS work as they do for cargo. ASYA_DRIVE_INSTALL_KIND names the
# package that is built.
set -eu

[ -f Cargo.lock ] || { echo "build-programs.sh: run it in the top folder of the source" >&2; exit 1; }
[ -d vendor ] || { echo "build-programs.sh: no vendor/ (packaging/package.py sources makes it)" >&2; exit 1; }

# Built in: Settings > About and `asya-drive-cli new-version` say by it how a newer version is installed
# (docs/DESIGN.md §21).
case "${ASYA_DRIVE_INSTALL_KIND:-}" in
    flatpak | rpm_dnf | rpm_zypper | deb | appimage) ;;
    *) echo "build-programs.sh: ASYA_DRIVE_INSTALL_KIND has to be flatpak, rpm_dnf, rpm_zypper, deb or appimage" >&2; exit 1 ;;
esac
# The day this version was released, from its heading in the changelog; none for a development version.
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
ASYA_DRIVE_RELEASED="$(sed -n "s/^## \[$version\] - \([0-9]\{4\}-[0-9][0-9]-[0-9][0-9]\)\$/\1/p" CHANGELOG.md)"
case "$version" in
    *-*) ;;
    *) [ -n "$ASYA_DRIVE_RELEASED" ] || { echo "build-programs.sh: CHANGELOG.md has no day for $version" >&2; exit 1; } ;;
esac
export ASYA_DRIVE_INSTALL_KIND ASYA_DRIVE_RELEASED

mkdir -p .cargo
cat > .cargo/config.toml <<'CONFIG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CONFIG

# The window's C and C++ code includes libwayland's and libxcb's headers, which openSUSE keeps in a
# folder of their own.
headers="$(pkg-config --cflags wayland-client xcb)"
CFLAGS="${CFLAGS:-} $headers"
CXXFLAGS="${CXXFLAGS:-} $headers"
export CFLAGS CXXFLAGS

# Nothing of the builder's own cargo folder takes part.
CARGO_HOME="$PWD/.cargo-home"
CARGO_INCREMENTAL=0
export CARGO_HOME CARGO_INCREMENTAL

# A new program is added here, in install.sh, and to each package (packaging/README.md). The Flatpak
# has no files on demand, so it leaves the mounting program out.
if [ "$ASYA_DRIVE_INSTALL_KIND" != flatpak ]; then
    set -- --package asya-drive-vfs
fi
exec cargo build --locked --offline --release --package asya-drived \
    --package asya-drive --package asya-drive-cli "$@"
