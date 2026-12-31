# SPDX-License-Identifier: GPL-3.0-or-later
#
# A Debian with what every desktop has and nothing of Asya Drive or Qt: tests/appimage_checks.py starts the AppImage here.
# The libraries are those that packaging/appimage/lay_out.py leaves to the system. packaging/run.sh builds and starts it.
ARG BASE
FROM ${BASE}
ENV DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8
RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        dbus-daemon dbus-bin fuse3 python3 util-linux procps \
        libegl1 libgl1 libx11-6 libx11-xcb1 libxcb1 libxcb-glx0 libxcb-randr0 libxcb-shm0 libxcb-sync1 libxcb-xfixes0 \
        libwayland-client0 libdbus-1-3 libfontconfig1 libfreetype6 libglib2.0-0t64 libgssapi-krb5-2 libbrotli1 \
        libzstd1 zlib1g libstdc++6 fonts-dejavu-core xkb-data \
    && apt-get clean
RUN useradd --create-home --uid 1001 --user-group --shell /bin/bash tester
