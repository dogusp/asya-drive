# SPDX-License-Identifier: GPL-3.0-or-later
#
# The add-ons for Dolphin and GNOME Files, for Fedora and openSUSE. A source package of its own: it
# needs the file managers' development files and none of the Rust, so Asya Drive itself is built
# without KDE's and GNOME's libraries. packaging/package.py sources renders this file, as
# it does asya-drive.spec; packaging/file-managers.sh builds it.

%global _description %{expand:
Asya Drive is a free cloud drive client for OneDrive and Google Drive. In a
folder whose files download when they are opened, this add-on shows which files
are on this computer, and adds "Download now", "Always keep on this device" and
"Free up space" to the right-click menu.}

Name:           asya-drive-file-managers
Version:        @NATIVE_VERSION@
Release:        %{?asya_drive_release}%{!?asya_drive_release:1}%{?dist}
Summary:        Asya Drive in Dolphin and GNOME Files
License:        GPL-3.0-or-later
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
URL:            https://github.com/dogusp/asya-drive
Source0:        %{url}/releases/download/v@VERSION@/asya-drive-@VERSION@.tar.xz

BuildRequires:  /usr/bin/dbus-daemon
BuildRequires:  cmake >= 3.25
BuildRequires:  cmake(KF6CoreAddons) >= 6.13
BuildRequires:  cmake(KF6KIO) >= 6.13
BuildRequires:  cmake(Qt6DBus) >= 6.8
BuildRequires:  cmake(Qt6Test) >= 6.8
BuildRequires:  cmake(Qt6Widgets) >= 6.8
BuildRequires:  gcc-c++
BuildRequires:  hicolor-icon-theme
BuildRequires:  pkgconfig(gio-2.0) >= 2.80
BuildRequires:  pkgconfig(libnautilus-extension-4)
BuildRequires:  python3
%if 0%{?suse_version}
BuildRequires:  kf6-extra-cmake-modules >= 6.13
%else
BuildRequires:  extra-cmake-modules >= 6.13
%endif

%description %{_description}

%package -n asya-drive-dolphin
Summary:        Asya Drive's marks and menu in Dolphin
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
Requires:       asya-drive-cli%{?_isa} >= %{version}
Requires:       hicolor-icon-theme
Supplements:    (asya-drive and dolphin)

%description -n asya-drive-dolphin %{_description}

This package is for Dolphin, KDE's file manager.

%package -n asya-drive-nautilus
Summary:        Asya Drive's marks and menu in GNOME Files
%if 0%{?suse_version}
Group:          Productivity/Networking/File-Sharing
%endif
Requires:       asya-drive-cli%{?_isa} >= %{version}
Requires:       hicolor-icon-theme
Supplements:    (asya-drive and nautilus)

%description -n asya-drive-nautilus %{_description}

This package is for Files (Nautilus), GNOME's file manager.

%prep
%autosetup -n asya-drive-@VERSION@

%build
export CFLAGS="%{?build_cflags}" CXXFLAGS="%{?build_cxxflags}" LDFLAGS="%{?build_ldflags}"
cmake -S file-managers -B file-managers/build \
    -DCMAKE_BUILD_TYPE=None \
    -DCMAKE_INSTALL_PREFIX=%{_prefix} \
    -DCMAKE_INSTALL_LIBDIR=%{_lib} \
    -DKDE_INSTALL_USE_QT_SYS_PATHS=ON \
    -DASYA_DRIVE_CLI=%{_bindir}/asya-drive-cli
cmake --build file-managers/build --parallel %{_smp_build_ncpus}

%install
DESTDIR=%{buildroot} cmake --install file-managers/build

%check
ctest --test-dir file-managers/build --output-on-failure

%files -n asya-drive-dolphin
%license LICENSE
%doc file-managers/README.md
%{_libdir}/qt6/plugins/kf6/kfileitemaction/asyadriveactions.so
%dir %{_libdir}/qt6/plugins/kf6/overlayicon
%{_libdir}/qt6/plugins/kf6/overlayicon/asyadriveoverlays.so
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-downloading.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-here.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-kept.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-online.svg

%files -n asya-drive-nautilus
%license LICENSE
%doc file-managers/README.md
%{_libdir}/nautilus/extensions-4/asya-drive-nautilus.so
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-downloading-symbolic.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-here-symbolic.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-kept-symbolic.svg
%{_datadir}/icons/hicolor/scalable/emblems/emblem-asya-drive-online-symbolic.svg

%changelog
* @RPM_DATE@ @MAINTAINER@ - @NATIVE_VERSION@-1
- See CHANGELOG.md.
