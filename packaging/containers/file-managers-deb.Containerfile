# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the .deb packages of the add-ons for the file managers: Debian or Ubuntu with their
# control file's own Build-Depends and lintian. packaging/file-managers.sh builds it; the packages
# are then built in it without a network.
ARG BASE
FROM ${BASE}
ENV DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8
ARG SYSTEM
COPY debian-file-managers-${SYSTEM} /tmp/source/debian
RUN apt-get update \
    && apt-get install --yes --no-install-recommends dpkg-dev lintian util-linux \
    && apt-get build-dep --yes --no-install-recommends /tmp/source \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --create-home builder
