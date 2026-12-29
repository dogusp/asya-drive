# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the .rpm packages: Fedora or openSUSE with the spec's own BuildRequires and rpmlint.
# packaging/run.sh builds it; the packages are then built in it without a network.
# rpmlint reads the spec in en_US.UTF-8, and takes the shell's word that it is missing for a finding.
ARG BASE
FROM ${BASE}
ENV LC_ALL=C.UTF-8
COPY asya-drive.spec /tmp/asya-drive.spec
RUN if command -v dnf >/dev/null; then \
        dnf install --assumeyes --setopt=install_weak_deps=False \
            rpm-build rpmlint util-linux glibc-langpack-en 'dnf-command(builddep)' \
        && dnf builddep --assumeyes --setopt=install_weak_deps=False /tmp/asya-drive.spec \
        && dnf clean all; \
    else \
        zypper --non-interactive refresh \
        && zypper --non-interactive install --no-recommends \
            rpm-build rpmlint util-linux systemd-rpm-macros \
        && rpmspec --query --buildrequires /tmp/asya-drive.spec \
            | xargs --delimiter='\n' zypper --non-interactive install --no-recommends -- \
        && zypper clean --all; \
    fi
RUN useradd --create-home builder
