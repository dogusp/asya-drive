#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# In the container of appimage.Containerfile, as root, without a network: builds the programs as the user `builder` from
# /sources, lays them out with Qt (packaging/appimage/lay_out.py) and wraps them into /out, with the .zsync file by which
# tools fetch only what changed. Run by packaging/run.sh.
set -euo pipefail

if [ "$(id -u)" = 0 ]; then
    install -d -o builder -g builder /home/builder/work /home/builder/out
    setpriv --reuid=builder --regid=builder --init-groups env -i \
        PATH="$PATH" HOME=/home/builder USER=builder LC_ALL=C.UTF-8 RUSTUP_HOME="$RUSTUP_HOME" JOBS="${JOBS:-4}" \
        SOURCE_DATE_EPOCH="$(cat /sources/SOURCE_DATE_EPOCH)" VERSION="$(cat /sources/VERSION)" \
        bash "$0"
    cp /home/builder/out/* /out/
    exit 0
fi

id=io.github.dogusp.AsyaDrive
cd /home/builder/work
tar -xf "/sources/asya-drive-$VERSION.tar.xz"
tree="$PWD/asya-drive-$VERSION"
mkdir "$tree/vendor"
tar -C "$tree/vendor" --strip-components=1 -xf "/sources/asya-drive-$VERSION-vendor.tar.xz"
cd "$tree"

echo "== the programs"
export QMAKE=/opt/qt/bin/qmake ASYA_DRIVE_INSTALL_KIND=appimage CARGO_BUILD_JOBS="$JOBS"
export CFLAGS="-O2 -g -fstack-protector-strong -D_FORTIFY_SOURCE=2" CXXFLAGS="-O2 -g -fstack-protector-strong -D_FORTIFY_SOURCE=2"
# lay_out.py says why it is the old kind of path. The programs have no path of this machine in them.
# shellcheck disable=SC2016  # $ORIGIN is the loader's
export RUSTFLAGS='-C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,$ORIGIN/../lib -C link-arg=-Wl,-z,relro,-z,now -C strip=symbols'" --remap-path-prefix=$tree=."
packaging/build-programs.sh

echo "== the folder"
app="$PWD/AppDir"
python3 -I packaging/appimage/lay_out.py /opt/qt target/release "$app"
python3 -I packaging/bundle.py licences appimage /opt/qt /opt/fetched/qt-sources "$PWD/licences"
cp -R licences/. "$app/usr/licences/"
install -m 0755 packaging/appimage/AppRun "$app/AppRun"
install -m 0644 "packaging/desktop/$id.desktop" "packaging/icons/$id.svg" "$app/"
ln -s "$id.svg" "$app/.DirIcon"
install -D -m 0644 "packaging/desktop/$id.desktop" "$app/usr/share/applications/$id.desktop"
install -D -m 0644 "packaging/metainfo/$id.metainfo.xml" "$app/usr/share/metainfo/$id.metainfo.xml"
icons="$app/usr/share/icons/hicolor"
install -D -m 0644 "packaging/icons/$id.svg" "$icons/scalable/apps/$id.svg"
install -D -m 0644 "packaging/icons/$id-symbolic.svg" "$icons/symbolic/apps/$id-symbolic.svg"
for icon in "crates/desktop/icons/$id"-tray-*-symbolic.svg; do
    install -m 0644 "$icon" "$icons/symbolic/apps/"
done
desktop-file-validate "$app/$id.desktop"
find "$app" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" {} +

echo "== the AppImage"
cd /home/builder/out
name="Asya-Drive-$VERSION-x86_64.AppImage"
# The address is for tools that update AppImages, when the user starts them; Asya Drive never asks it.
ARCH=x86_64 /opt/appimagetool/AppRun --no-appstream --comp zstd \
    --runtime-file /opt/fetched/runtime \
    --updateinformation "gh-releases-zsync|dogusp|asya-drive|latest|Asya-Drive-*-x86_64.AppImage.zsync" \
    "$app" "$name"
[ -s "$name.zsync" ] || { echo "build-appimage.sh: appimagetool made no .zsync" >&2; exit 1; }
# As a user without FUSE does it. No display and no daemon is needed for these.
mkdir ../unpacked
(cd ../unpacked && "../out/$name" --appimage-extract >/dev/null)
"../unpacked/squashfs-root/AppRun" cli --version | grep -F "$VERSION"
"../unpacked/squashfs-root/AppRun" --background-service --version | grep -F "$VERSION"
