# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the .rpm packages of the add-ons for the file managers: Fedora or openSUSE with the spec's
# own BuildRequires and rpmlint. packaging/file-managers.sh builds it; the packages are then built in
# it without a network.
ARG BASE
FROM ${BASE}
ENV LC_ALL=C.UTF-8
COPY asya-drive-file-managers.spec /tmp/file-managers.spec
RUN if command -v dnf >/dev/null; then \
        dnf install --assumeyes --setopt=install_weak_deps=False \
            rpm-build rpmlint util-linux glibc-langpack-en 'dnf-command(builddep)' \
        && dnf builddep --assumeyes --setopt=install_weak_deps=False /tmp/file-managers.spec \
        && dnf clean all; \
    else \
        zypper --non-interactive refresh \
        && zypper --non-interactive install --no-recommends rpm-build rpmlint util-linux \
        && rpmspec --query --buildrequires /tmp/file-managers.spec \
            | xargs --delimiter='\n' zypper --non-interactive install --no-recommends -- \
        && zypper clean --all; \
    fi
RUN useradd --create-home builder
