# SPDX-License-Identifier: GPL-3.0-or-later
#
# Asya Drive for Fedora and openSUSE. packaging/package.py sources renders this file (the version and
# the date) next to the two archives it names; packaging/README.md says how it is built.
#
# Three packages: asya-drive-daemon (the service, no Qt), Asya Drive (the window) and asya-drive-cli (the
# command line, no Qt); the last two need the first.

# qmake6 is there when the package is built; without it (reading the spec elsewhere) the value is
# a harmless 0.
%global qt_version %(qmake6 -query QT_VERSION 2>/dev/null || echo 0)
%global qt_next %(echo %{qt_version} | awk -F. '{ print $1 "." $2 + 1 }')
%if 0%{?suse_version}
%global qt_gui libQt6Gui6
%global qt_qml qt6-declarative-imports
%global dbus_common dbus-1-common
%else
%global qt_gui qt6-qtbase-gui%{?_isa}
%global qt_qml qt6-qtdeclarative%{?_isa}
%global dbus_common dbus-common
%endif

# The window is linked with lld (cxx-qt), which cannot read GCC's LTO objects. Rust does its own
# LTO (Cargo.toml).
%global _lto_cflags %{nil}
%{!?build_rustflags:%global build_rustflags -Cdebuginfo=2 -Cstrip=none -Cforce-frame-pointers=yes}

%global app_id io.github.dogusp.AsyaDrive

Name:           asya-drive
Version:        @NATIVE_VERSION@
Release:        %{?asya_drive_release}%{!?asya_drive_release:1}%{?dist}
Summary:        Cloud drive client for OneDrive and Google Drive
License:        GPL-3.0-or-later AND Apache-2.0 AND BSD-3-Clause AND ISC AND MIT AND MIT-0 AND OFL-1.1 AND Unicode-3.0 AND Zlib
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
URL:            https://github.com/dogusp/asya-drive
# Both are attached to the GitHub release of the version.
Source0:        %{url}/releases/download/v@VERSION@/%{name}-@VERSION@.tar.xz
# Every crate of Cargo.lock, for a build without a network: cargo vendor --locked.
Source1:        %{url}/releases/download/v@VERSION@/%{name}-@VERSION@-vendor.tar.xz

BuildRequires:  cargo >= 1.89
BuildRequires:  desktop-file-utils
BuildRequires:  gcc-c++
BuildRequires:  lld
BuildRequires:  pkgconfig
BuildRequires:  rust >= 1.89
BuildRequires:  systemd-rpm-macros
%if 0%{?suse_version}
BuildRequires:  AppStream
BuildRequires:  hicolor-icon-theme
BuildRequires:  libxcb-devel
BuildRequires:  qt6-base-devel >= 6.8
BuildRequires:  qt6-base-private-devel
BuildRequires:  qt6-declarative-devel
%else
BuildRequires:  appstream
# Lists the crates built in as Provides: bundled(crate(...)).
BuildRequires:  cargo-rpm-macros
BuildRequires:  libxcb-devel
BuildRequires:  qt6-qtbase-devel >= 6.8
BuildRequires:  qt6-qtbase-private-devel
BuildRequires:  qt6-qtdeclarative-devel
%endif
BuildRequires:  wayland-devel

Requires:       %{name}-daemon%{?_isa} = %{version}-%{release}
Requires:       hicolor-icon-theme
# The window uses Qt's QPA interface, stable only within one Qt minor version (ARCHITECTURE §9):
# at least the Qt it was built with, below the next minor.
Requires:       (%{qt_gui} >= %{qt_version} with %{qt_gui} < %{qt_next}~)
# The QML modules it loads at run time, which no library dependency shows.
Requires:       (%{qt_qml} >= %{qt_version} with %{qt_qml} < %{qt_next}~)

%description
Asya Drive is a free cloud drive client for Linux, the same on every
distribution and every desktop, for OneDrive and Google Drive.

This is an early development version. It keeps a folder on this computer in
step with your cloud drive, both ways: what you add, change or delete on one
side is added, changed or deleted on the other too. Deleted files go to the
trash here, and to the recycle bin on OneDrive or the trash on Google Drive.

This package holds the window.

%package daemon
Summary:        Background service of the Asya Drive cloud drive client
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
Requires:       %{dbus_common}
Requires:       hicolor-icon-theme
# Sign-ins are kept in the Secret Service, whichever one the desktop brings.
%if 0%{?suse_version}
Recommends:     (gnome-keyring or kwalletd6 or keepassxc)
%else
Recommends:     (gnome-keyring or kf6-kwallet or keepassxc)
%endif
# Files on demand: fusermount3.
Recommends:     fuse3
Recommends:     xdg-desktop-portal
Recommends:     xdg-utils
%{?systemd_requires}

%description daemon
The background service of Asya Drive, a cloud drive client: a systemd user
service that the session bus starts when it is needed. It needs no desktop.

%package cli
Summary:        Command line of the Asya Drive cloud drive client
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
Requires:       %{name}-daemon%{?_isa} = %{version}-%{release}

%description cli
The command line of Asya Drive, a cloud drive client: shows the accounts, the
folders on their drives and how syncing goes, sets up the folder an account is
synced with, and pauses and resumes syncing. It needs no desktop, but accounts
can only be added in the window so far.

%prep
%autosetup -n %{name}-@VERSION@ -a 1

%build
export CFLAGS="%{?build_cflags}" CXXFLAGS="%{?build_cxxflags}" LDFLAGS="%{?build_ldflags}"
export RUSTFLAGS="%{build_rustflags}"
export CARGO_BUILD_JOBS="%{_smp_build_ncpus}"
%if 0%{?suse_version}
export ASYA_DRIVE_INSTALL_KIND=rpm_zypper
%else
export ASYA_DRIVE_INSTALL_KIND=rpm_dnf
%endif
sh packaging/build-programs.sh
%if 0%{?fedora}
%cargo_vendor_manifest
%endif

%install
sh packaging/install.sh %{buildroot} %{_prefix}

%check
# The project's own tests run in its CI, on Debian and Fedora, for the same commit: they need a
# session bus, a keyring and the development-only crates. Here: what the package adds.
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/%{app_id}.metainfo.xml
%{buildroot}%{_bindir}/asya-drived --version | grep -q -F -w -- '@VERSION@'
%{buildroot}%{_bindir}/asya-drive-cli --version | grep -q -F -w -- '@VERSION@'

%post daemon
%systemd_user_post asya-drived.service asya-drive-mount.service

%preun daemon
# Not systemd's macro for this: on a removal it also disables the unit for every user who is logged in. That is their own
# "Start at login", a setting like the others, which stays for the next installation. The .deb does the same.
# What an administrator enabled for everybody goes, as with the macro.
if [ $1 -eq 0 ]; then
    systemctl --quiet --global disable --no-warn asya-drived.service asya-drive-mount.service || :
    if [ -d /run/systemd/system ]; then
        managers="$(systemctl --no-legend --plain list-units 'user@*.service' \
            | sed -n 's/^ *user@\([0-9][0-9]*\)\.service.*/\1/p')" || :
        # The mounting program after the daemon, whose folders it takes away when that is gone.
        for unit in asya-drived.service asya-drive-mount.service; do
            for uid in $managers; do
                SYSTEMD_BUS_TIMEOUT=15s systemctl --quiet --user --machine="$uid@" stop "$unit" || :
            done
        done
    fi
fi

%postun daemon
# The mounting program is left alone: it unmounts for the old daemon and ends, and the new daemon starts the new one.
%systemd_user_postun_with_restart asya-drived.service
# A removal, not an upgrade. It only tells: packaging/README.md says why the folders are not changed from here.
if [ $1 -eq 0 ]; then
    cat <<'EOF' || :
Asya Drive was removed. Files, accounts and settings of its users stay.
If a folder downloaded its files only when they were opened, it looks empty now.
What was on this computer is in a hidden folder beside it, whose name ends in
"(Asya Drive)"; the rest is in the cloud drive. To make it an ordinary folder:
Install Asya Drive again, run "asya-drive-cli before-removal" as the user whose
folder it is, and remove it then.
EOF
fi

%files
%license LICENSE THIRD-PARTY-LICENSES
%if 0%{?fedora}
%license cargo-vendor.txt
%endif
%{_bindir}/asya-drive
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg
%{_datadir}/metainfo/%{app_id}.metainfo.xml
%{_mandir}/man1/asya-drive.1*

%files daemon
%license LICENSE THIRD-PARTY-LICENSES
%if 0%{?fedora}
%license cargo-vendor.txt
%endif
%doc CHANGELOG.md README.md
%{_bindir}/asya-drived
%{_datadir}/dbus-1/services/%{app_id}.Daemon.service
%{_datadir}/dbus-1/services/%{app_id}.Mount.service
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-tray-*-symbolic.svg
%{_mandir}/man1/asya-drived.1*
%{_prefix}/libexec/asya-drive-mount
%{_userunitdir}/asya-drive-mount.service
%{_userunitdir}/asya-drived.service

%files cli
%license LICENSE THIRD-PARTY-LICENSES
%if 0%{?fedora}
%license cargo-vendor.txt
%endif
%{_bindir}/asya-drive-cli
%{_mandir}/man1/asya-drive-cli.1*

%changelog
* @RPM_DATE@ @MAINTAINER@ - @NATIVE_VERSION@-1
- See CHANGELOG.md.
