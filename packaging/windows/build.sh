#!/bin/bash
# Builds the installer for Windows, in Git's bash on a Windows with Visual Studio 2022's C++ tools, Python and Rust.
#
#   packaging/windows/build.sh [--older] <folder>
#
# <folder> must not exist. It receives asya-drive-<version>-x86_64-setup.exe and SHA256SUMS. With --older it also gets, for
# test.sh, older/, the same programs as version 0.0.1 with a few files more, and fails/, a version 999.0.0 whose
# installation fails when nearly everything is copied.
#
#   QT, QMAKE   Qt and its qmake.exe (.github/ports/qt.sh programs)
#
# windeployqt, Qt's own tool, finds the QML modules and plugins. It changes nothing in Qt's libraries here
# (--no-patchqt), so they keep the signature of the Qt Company; qt.conf tells them where they are. Nothing is signed by us
# and nothing is published.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
older=0
if [[ ${1:-} == --older ]]; then older=1; shift; fi
out=${1:?usage: $0 [--older] <folder>}
[[ ! -e $out ]] || { echo "error: $out exists already" >&2; exit 1; }
: "${QT:?}" "${QMAKE:?}"
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$root"
# Windows has a sort and a find of its own.
export PATH=/usr/bin:$PATH
# Options that begin with one slash stay as they are.
export MSYS2_ARG_CONV_EXCL='*'
windows() { cygpath -w "$1"; }
qt=$(cygpath -u "$QT")
python=${PYTHON:-python}
work=$out/work
bundle=$work/bundle
mkdir -p "$bundle" "$work/sources" "$work/resources"

version='' numbers='' released=''
while IFS='=' read -r name value; do
  case $name in
    version) version=$value ;;
    numbers) numbers=$value ;;
    released) released=$value ;;
  esac
done < <("$python" -I "$(windows "$here/../bundle.py")" version | tr -d '\r')
[[ -n $version && -n $numbers ]] || { echo "error: no version" >&2; exit 1; }
# Built in: Settings > About and `asya-drive-cli new-version` say by it how a newer version is installed (docs/DESIGN.md §21).
export ASYA_DRIVE_INSTALL_KIND=windows ASYA_DRIVE_RELEASED=$released

echo "== licences"
# This and the installer's compiler come first: they take a minute, and the rest half an hour.
"$root/.github/ports/qt.sh" sources "$work/sources"
"$python" -I "$(windows "$here/../bundle.py")" licences windows "$(windows "$qt")" "$(windows "$work/sources")" \
  "$(windows "$bundle/licences")"

echo "== Inno Setup"
read -r sum address < <(grep -v '^#' "$here/inno.txt" | tr -d '\r')
(cd "$work" && curl --proto '=https' --proto-redir '=https' --tlsv1.2 --retry 5 -fsSL -o get-inno.exe "$address")
echo "$sum *$work/get-inno.exe" | sha256sum --check --quiet
# For this user and "portable", its own word for: the files, and nothing in the registry or the Start menu.
timeout 300 "$work/get-inno.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /PORTABLE=1 \
  "/DIR=$(windows "$work/inno")" "/LOG=$(windows "$work/inno.log")" || { cat "$work/inno.log" >&2; exit 1; }
[[ -s $work/inno/ISCC.exe ]] || { cat "$work/inno.log" >&2; echo "error: no compiler came" >&2; exit 1; }

echo "== the programs"
programs=$(cygpath -u 'C:\Program Files (x86)')
kits=("$programs/Windows Kits/10/bin/"10.*/x64/rc.exe)
rc=${kits[${#kits[@]} - 1]}
[[ -x $rc ]] || { echo "error: there is no rc.exe of Windows' SDK" >&2; exit 1; }
# No path of this machine in them, and no time.
RUSTFLAGS="--remap-path-prefix=$(windows "$root")=. --remap-path-prefix=$(windows "${CARGO_HOME:-$HOME/.cargo}")=cargo -C link-arg=/Brepro"
export RUSTFLAGS
CARGO_TARGET_DIR=$(windows "$root/target")
export CARGO_TARGET_DIR
# `program <name> <what Windows calls it> <manifest>`: the package has the program's name.
program() {
  local resources=$work/resources/$1
  mkdir -p "$resources"
  {
    printf '#define VERSION_NUMBERS %s,0\n' "${numbers//./,}"
    printf '#define VERSION_TEXT "%s"\n#define PROGRAM_TEXT "%s"\n' "$version" "$2"
    printf '#define PROGRAM_FILE "%s.exe"\n#define MANIFEST_FILE "%s"\n' "$1" "$3"
  } > "$resources/program.h"
  (cd "$here" && "$rc" /nologo "/i$(windows "$resources")" "/fo$(windows "$resources/program.res")" program.rc)
  cargo rustc --release --locked --package "$1" --bin "$1" -- \
    -C "link-arg=$(windows "$resources/program.res")" -C link-arg=/MANIFEST:NO
  cp "$root/target/release/$1.exe" "$bundle/"
}
program asya-drived 'Asya Drive background service' background.manifest
program asya-drive 'Asya Drive' program.manifest
program asya-drive-cli 'Asya Drive command line' program.manifest

echo "== Qt"
# The window uses no network, no database and no style of Qt's.
"$qt/bin/windeployqt.exe" --release --no-patchqt --no-translations --no-compiler-runtime \
  --no-system-d3d-compiler --no-system-dxc-compiler --no-opengl-sw \
  --skip-plugin-types generic,networkinformation,qmltooling,sqldrivers,styles,tls \
  --qmldir "$(windows "$root/app/qml")" --plugindir "$(windows "$bundle/plugins")" \
  --qml-deploy-dir "$(windows "$bundle/qml")" "$(windows "$bundle/asya-drive.exe")"
cp "$here/qt.conf" "$bundle/"
cp "$root/app/resources/images/app-icon.png" "$bundle/asya-drive.png"

echo "== Microsoft's libraries"
# Beside the programs, which needs no administrator: "local deployment"
# (https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files).
studio=$("$programs/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' \
  -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | tr -d '\r')
runtimes=("$(cygpath -u "$studio")"/VC/Redist/MSVC/14.*/x64/Microsoft.VC*.CRT)
cp "${runtimes[${#runtimes[@]} - 1]}"/*.dll "$bundle/"

# A part that is missing gives no error before it is needed.
missing=0
for part in asya-drive.exe asya-drived.exe asya-drive-cli.exe asya-drive.png qt.conf Qt6Core.dll Qt6Gui.dll Qt6Qml.dll \
  Qt6Quick.dll vcruntime140.dll vcruntime140_1.dll msvcp140.dll plugins/platforms/qwindows.dll qml/QtQuick/qmldir \
  qml/QtQuick/{Effects,Layouts,Shapes,Templates}/qmldir licences/{LICENSE,ADDITIONAL-PERMISSION,THIRD-PARTY-LICENSES,SOURCES}.txt \
  licences/Qt/LGPL-3.0-only.txt; do
  [[ -s $bundle/$part ]] || { echo "error: $part is not in the bundle" >&2; missing=1; }
done
((missing == 0)) || { find "$bundle" -type f | sort; exit 1; }

# `installer <version> <numbers> <folder> [<more options of the compiler>]`
installer() {
  local label=$1 number=$2 into=$3
  shift 3
  mkdir -p "$into"
  # What is ours, for the installer that comes after this one (asya-drive.iss, Sweep).
  : > "$bundle/asya-drive.files"
  (cd "$bundle" && find . -type f -printf '%P\n' | LC_ALL=C sort | tr / '\134') > "$work/files"
  cp "$work/files" "$bundle/asya-drive.files"
  "$work/inno/ISCC.exe" /Qp "/DVersion=$label" "/DNumbers=$number" "/DBundle=$(windows "$bundle")" "/O$(windows "$into")" \
    "$@" "$(windows "$here/asya-drive.iss")"
}
echo "== the installer"
installer "$version" "$numbers" "$out"
(cd "$out" && sha256sum -- *-setup.exe > SHA256SUMS && cat SHA256SUMS)
if ((older)); then
  echo "== the two for the test"
  installer 999.0.0 999.0.0 "$out/fails" /DFailsHalfWay
  mkdir -p "$bundle/plugins/old" "$bundle/qml/Old"
  echo old | tee "$bundle/old.dll" "$bundle/qml/Old/qmldir" > "$bundle/plugins/old/one.dll"
  installer 0.0.1 0.0.1 "$out/older"
fi
rm -r "${work:?}"
