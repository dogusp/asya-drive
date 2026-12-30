#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# In a container of file-managers-rpm.Containerfile or file-managers-deb.Containerfile, as root,
# without a network: builds the add-ons' packages as the user `builder` from /sources into /out, runs
# their tests, and checks them with rpmlint or lintian. Run by packaging/file-managers.sh; SYSTEM is
# its target.
set -euo pipefail

version="$(cat /sources/VERSION)"
epoch="$(cat /sources/SOURCE_DATE_EPOCH)"
as_builder() {
    local folder="$1"
    shift
    setpriv --reuid=builder --regid=builder --init-groups env --chdir="$folder" \
        HOME=/home/builder USER=builder SOURCE_DATE_EPOCH="$epoch" "$@"
}

case "$SYSTEM" in
    fedora | opensuse)
        top=/home/builder/rpmbuild
        install -d -o builder -g builder "$top" "$top/SOURCES"
        install -o builder -g builder -m 0644 "/sources/asya-drive-$version.tar.xz" "$top/SOURCES/"
        install -o builder -g builder -m 0644 /sources/asya-drive-file-managers.spec "$top/"
        as_builder "$top" rpmbuild --define "_topdir $top" --define "_buildhost localhost" \
            --define "_smp_build_ncpus ${JOBS:-4}" \
            --define "use_source_date_epoch_as_buildtime 1" \
            --define "clamp_mtime_to_source_date_epoch 1" \
            --define "build_mtime_policy clamp_to_source_date_epoch" \
            -ba "$top/asya-drive-file-managers.spec"
        cp "$top"/RPMS/*/*.rpm "$top"/SRPMS/*.rpm /out/
        rpmlint --version
        mapfile -t packages < <(find /out -maxdepth 1 -name '*.rpm' ! -name '*-debug*' | sort)
        rpmlint --strict --config /packaging/rpm/rpmlint.toml "${packages[@]}"
        ;;
    debian13 | ubuntu26.04)
        native="${version/-/\~}"
        work=/home/builder/work
        tree="$work/asya-drive-$version"
        install -d "$work"
        cp "/sources/asya-drive-$version.tar.xz" \
            "$work/asya-drive-file-managers_$native.orig.tar.xz"
        tar -C "$work" -xf "/sources/asya-drive-$version.tar.xz"
        cp -R "/sources/debian-file-managers-$SYSTEM" "$tree/debian"
        chown -R builder:builder "$work"
        as_builder "$tree" DEB_BUILD_OPTIONS="parallel=${JOBS:-4}" \
            dpkg-buildpackage --unsigned-source --unsigned-changes --build=full
        find "$work" -maxdepth 1 -type f -exec cp {} /out/ \;
        lintian --version
        as_builder "$work" bash -c \
            'lintian --info --display-info --fail-on error,warning --tag-display-limit 0 ./*.changes'
        ;;
    *)
        echo "build-file-managers.sh: unknown system: $SYSTEM" >&2
        exit 2
        ;;
esac
