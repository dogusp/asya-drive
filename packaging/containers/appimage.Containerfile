# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the AppImage: on Rocky Linux 9, whose glibc (2.34) is the oldest that Qt's own build for Linux runs with, so that
# the programs run wherever that Qt does. What isn't Rocky's is fetched here and checked (packaging/appimage/build.txt);
# the build itself has no network. packaging/run.sh builds it, with packaging/appimage as its folder.
ARG BASE
FROM ${BASE}
ENV LC_ALL=C.UTF-8
# crb has the -devel packages.
RUN dnf install --assumeyes --setopt=install_weak_deps=False 'dnf-command(config-manager)' \
    && dnf config-manager --set-enabled crb \
    && dnf install --assumeyes --setopt=install_weak_deps=False \
        gcc-c++ lld make pkgconf-pkg-config binutils python3 bsdtar xz findutils util-linux \
        wayland-devel libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel \
        libglvnd-devel mesa-libGL-devel mesa-libEGL-devel fontconfig freetype dbus-libs glib2 krb5-libs libbrotli \
        libwayland-cursor libwayland-egl \
        xcb-util xcb-util-cursor xcb-util-image xcb-util-keysyms xcb-util-renderutil xcb-util-wm \
        desktop-file-utils file \
    && dnf clean all
COPY build.txt fetch.sh /opt/fetch/
RUN /opt/fetch/fetch.sh /opt/fetch/build.txt /opt/fetched \
    && mkdir /opt/qt \
    && for archive in qtbase qtdeclarative icu; do \
           bsdtar -xf "/opt/fetched/$archive.7z" -C /opt/qt && rm "/opt/fetched/$archive.7z" || exit 1; \
       done \
    && mv /opt/qt/libicu* /opt/qt/lib/ \
    && /opt/qt/bin/qmake -query \
    && chmod 755 /opt/fetched/appimagetool \
    && (cd /opt && fetched/appimagetool --appimage-extract >/dev/null && mv squashfs-root appimagetool) \
    && chmod -R a+rX /opt/appimagetool /opt/qt /opt/fetched
# Rust's own archives, not rustup, which would fetch the toolchain itself without a checksum of ours.
RUN mkdir /tmp/rust \
    && for part in rustc cargo rust-std; do \
           bsdtar -xf "/opt/fetched/$part.tar.xz" -C /tmp/rust --strip-components=1 \
               && bash /tmp/rust/install.sh --prefix=/opt/rust --disable-ldconfig \
               && rm -rf "/opt/fetched/$part.tar.xz" /tmp/rust/* || exit 1; \
       done \
    && rmdir /tmp/rust
# ldconfig and useradd are in sbin.
ENV PATH=/opt/rust/bin:/usr/bin:/bin:/usr/sbin:/sbin
RUN rustc --version && cargo --version
RUN useradd --create-home builder
