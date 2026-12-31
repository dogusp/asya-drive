#!/bin/bash
# Installs, starts, updates and removes Asya Drive on Windows, in Git's bash, and looks that nothing is left and no file of the user's
# was touched.
#
#   packaging/windows/test.sh <folder of build.sh --older> <folder for logs>
#
# It uses the user's own folders and registry, so it runs only on a machine that is thrown away afterwards, with
# ASYA_DRIVE_THROWAWAY_MACHINE=yes. It refuses one where Asya Drive is already. It has no account: with one, by hand
# (packaging/README.md, "To be tried").
set -euo pipefail

[[ ${ASYA_DRIVE_THROWAWAY_MACHINE:-} == yes ]] || { echo "error: see the top of $0" >&2; exit 2; }
packages=$(cd "$1" && pwd)
mkdir -p "$2"
kept=$(cd "$2" && pwd)
export PATH=/usr/bin:$PATH
export MSYS2_ARG_CONV_EXCL='*'
setups=("$packages"/asya-drive-*-setup.exe)
olders=("$packages"/older/asya-drive-*-setup.exe)
failing=("$packages"/fails/asya-drive-*-setup.exe)
setup=${setups[0]} older=${olders[0]} fails=${failing[0]}
local=$(cygpath -u "${LOCALAPPDATA:?}")
place="$local/Programs/Asya Drive"
data="$local/Asya Drive"
menu="$(cygpath -u "${APPDATA:?}")/Microsoft/Windows/Start Menu/Programs/Asya Drive.lnk"
user=$(powershell.exe -NoProfile -Command '[Security.Principal.WindowsIdentity]::GetCurrent().User.Value' | tr -d '\r')
entry='Software\Microsoft\Windows\CurrentVersion\Uninstall\io.github.dogusp.AsyaDrive_is1'
login='Software\Microsoft\Windows\CurrentVersion\Run'
toasts='Software\Classes\AppUserModelId\io.github.dogusp.AsyaDrive'
folders='HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager'

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }
has_key() { reg.exe query "$1" > /dev/null 2>&1; }
has_value() { reg.exe query "$1" /v "$2" > /dev/null 2>&1; }
version_there() { reg.exe query "HKCU\\$entry" /v DisplayVersion | tr -d '\r' | awk '$1 == "DisplayVersion" { print $3 }'; }
# The numbers of the running processes of a program.
running() {
  powershell.exe -NoProfile -Command "Get-Process -Name $1 -ErrorAction SilentlyContinue | ForEach-Object Id" | tr -d '\r'
}
# `within <seconds> <what is waited for> <command...>`
within() {
  local seconds=$1 what=$2 count
  shift 2
  for ((count = 0; count < seconds; count++)); do
    if "$@"; then return 0; fi
    sleep 1
  done
  fail "after $seconds seconds not yet: $what"
}
# The number of the service itself, not of the process that starts it again after an error.
service() {
  powershell.exe -NoProfile -Command "Get-CimInstance Win32_Process -Filter \"Name='asya-drived.exe'\" |
    Where-Object CommandLine -like '*--watched*' | ForEach-Object ProcessId" | tr -d '\r'
}
is_another() { local now; now=$(service); [[ -n $now && $now != "$1" ]]; }
runs() { [[ -n $(running "$1") ]]; }
ended() { [[ -z $(running "$1") ]]; }
# After a Setup named by its log. One that ran as administrator, with rights the user's other programs don't have, must not
# start the service.
service_as_before() {
  if grep -q 'Started as administrator' "$kept/$1.log"; then
    sleep 5
    ended asya-drived || fail "the service was started as administrator"
    cli accounts > /dev/null
  fi
  within 30 "the service" runs asya-drived
}
programs_there() { (cd "$place" && find . -type f -exec sha256sum {} + | LC_ALL=C sort -k 2); }
nothing_beside() {
  local beside
  for beside in "$place".*; do
    if [[ -e $beside ]]; then fail "$beside is left"; fi
  done
}
is_gone() { [[ ! -e $place ]]; }
# As Setup leaves the folder of a version that is out of the way: `set_aside <folder>`.
set_aside() {
  local program
  for program in asya-drive asya-drive-cli asya-drived; do mv "$1/$program.exe" "$1/$program.exe.aside"; done
}
# Has another program keep a file open, until `let_go`.
hold() {
  rm -f "$kept/held"
  powershell.exe -NoProfile -Command "\$held = [IO.File]::Open('$(cygpath -w "$1")', 'Open', 'Read', 'Read')
    New-Item -ItemType File '$(cygpath -w "$kept/held")' | Out-Null; Start-Sleep 600; \$held.Close()" &
  holder=$!
  within 30 "a program that has a file open" test -e "$kept/held"
}
let_go() {
  kill "$holder"
  wait "$holder" || true
}
same_programs() {
  # The uninstaller's own files have the time in them.
  diff <(grep -v 'unins000' "$kept/programs.txt") <(programs_there | grep -v 'unins000') || fail "the programs are not whole"
}
# `install <setup> <name of the log>`
install() {
  timeout 600 "$1" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(cygpath -w "$kept/$2.log")"
}
refused() {
  if install "$@"; then fail "$2: it was installed"; fi
}
# The uninstaller goes on in a copy of itself; the folder goes last.
remove() {
  timeout 300 "$place/unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART "/LOG=$(cygpath -w "$kept/$1.log")" "${@:2}"
}
# Not through a pipe, which would stay open if the service it starts got a hold of it.
cli() { "$place/asya-drive-cli.exe" "$@" > "$kept/answer.txt"; tr -d '\r' < "$kept/answer.txt"; }
files_of_the_user() { find "$HOME/OneDrive - Test" "$HOME/Documents/asya-drive-test" -type f -exec sha256sum {} + | sort; }
untouched() { files_of_the_user | diff "$kept/files.txt" - || fail "a file of the user's is not as it was"; }

[[ ! -e $place && ! -e $data ]] || fail "Asya Drive is here already"
(cd "$packages" && tr -d '\r' < SHA256SUMS | sha256sum --check)
mkdir -p "$HOME/OneDrive - Test/Photos" "$HOME/Documents/asya-drive-test"
echo mine > "$HOME/OneDrive - Test/Photos/one.txt"
echo mine > "$HOME/Documents/asya-drive-test/two.txt"
files_of_the_user > "$kept/files.txt"

say "refuses a folder that has somebody else's files"
mkdir -p "$place"
echo theirs > "$place/Qt6Core.dll"
refused "$older" foreign
[[ $(cat "$place/Qt6Core.dll") == theirs && $(find "$place" -type f | wc -l) == 1 ]] || fail "their folder was changed"
rm -r "${place:?}"
if has_key "HKCU\\$entry"; then fail "Windows thinks it is installed"; fi

say "installs the older version, for this user"
install "$older" older
[[ $(version_there) == 0.0.1 ]] || fail "Windows says it is $(version_there)"
[[ -s $menu ]] || fail "it is not in the Start menu"
has_value "HKCU\\$toasts" DisplayName || fail "notifications have no name"
if has_value "HKCU\\$login" 'Asya Drive'; then fail "the installer turned on starting at login"; fi
if has_key "HKLM\\$entry"; then fail "it wrote to the whole computer"; fi
test -s "$place/old.dll"

# Nothing of the machine that built it, Qt least of all.
unset QT QMAKE
system=$(cygpath -u "$SYSTEMROOT")
export PATH=/usr/bin:$system/System32:$system:$system/System32/WindowsPowerShell/v1.0

say "the service and the command line work"
cli --version
cli accounts
runs asya-drived || fail "the service was not started"

say "the service comes back after a crash, and not after Quit"
crashed=$(service)
[[ -n $crashed ]] || fail "nothing watches over the service"
taskkill.exe /f /pid "$crashed"
within 30 "the service is there again" is_another "$crashed"
cli accounts
cli quit
within 60 "the service has ended" ended asya-drived
# Longer than the first wait.
sleep 10
ended asya-drived || fail "it came back after Quit"
cli accounts

say "the window works"
start_window() {
  "$place/asya-drive.exe" &
  within 60 "the window" has_window
}
has_window() {
  [[ $(powershell.exe -NoProfile -Command \
    '(Get-Process -Name asya-drive -ErrorAction SilentlyContinue).MainWindowTitle' | tr -d '\r') == *'Asya Drive'* ]]
}
# Only the program's own resources have this name: with it Qt finds the icon for the window and the taskbar.
grep -a -q IDI_ICON1 < <(tr -d '\0' < "$place/asya-drive.exe") || fail "the window has no icon"
start_window
powershell.exe -NoProfile -Command '(Get-Process -Name asya-drive).Modules.FileName' | tr -d '\r' > "$kept/libraries.txt"
grep -i 'qt6\|vcruntime\|msvcp' "$kept/libraries.txt"
if grep -i '\\qt6' "$kept/libraries.txt" | grep -v -i -F 'Programs\Asya Drive'; then fail "it uses another Qt"; fi
# Windows 11 opens its snap layouts over the button that the window names as its maximise button (HTMAXBUTTON, 9).
# shellcheck disable=SC2016 # The dollars are PowerShell's.
names_its_maximise_button() {
  [[ $(powershell.exe -NoProfile -Command '
    Add-Type -Namespace Asya -Name Native -MemberDefinition @"
      [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr window, int message, IntPtr w, IntPtr l);
      [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, int[] edges);
      [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
"@
    [void][Asya.Native]::SetProcessDPIAware()
    $window = (Get-Process -Name asya-drive).MainWindowHandle
    $edges = New-Object int[] 4
    [void][Asya.Native]::GetWindowRect($window, $edges)
    foreach ($down in 10, 20, 30, 40) {
      for ($x = $edges[2] - 200; $x -lt $edges[2]; $x += 4) {
        $place = [IntPtr]((($edges[1] + $down) -shl 16) -bor ($x -band 0xffff))
        if ([Asya.Native]::SendMessage($window, 0x84, [IntPtr]::Zero, $place) -eq 9) { "found"; exit }
      }
    }' | tr -d '\r') == found ]]
}
build=$(powershell.exe -NoProfile -Command '[Environment]::OSVersion.Version.Build' | tr -d '\r')
if ((build >= 22000)); then within 20 "the maximise button Windows asks for" names_its_maximise_button; fi

say "is updated while it runs"
mkdir -p "$data"
echo mine > "$data/asya-drive-test.txt"
reg.exe add "HKCU\\$login" /v 'Asya Drive' /t REG_SZ /d "\"$(cygpath -w "$place.before1/asya-drived.exe")\"" /f
echo theirs > "$place/plugins/theirs.txt"
before=$(running asya-drived)
install "$setup" update
[[ $(version_there) != 0.0.1 ]] || fail "it is still the older one"
[[ ! -e $place/old.dll && ! -e $place/plugins/old && ! -e $place/qml/Old ]] || fail "files of the older version are left"
service_as_before update
nothing_beside
[[ $(cat "$place/plugins/theirs.txt") == theirs ]] || fail "somebody's file in the program's folder is gone"
rm "$place/plugins/theirs.txt"
[[ $(running asya-drived) != "$before" ]] || fail "the older service is still running"
ended asya-drive || fail "the older window is still open"
[[ $(cat "$data/asya-drive-test.txt") == mine ]] || fail "the user's data changed"
reg.exe query "HKCU\\$login" /v 'Asya Drive' | grep -F "\"$(cygpath -w "$place/asya-drived.exe")\"" ||
  fail "starting at login was turned off, or starts something else"
cli accounts
untouched

say "refuses an older version over it, and the service goes on"
now=$(version_there)
before=$(running asya-drived)
refused "$older" downgrade
[[ $(version_there) == "$now" && $(running asya-drived) == "$before" ]] || fail "something changed"

say "an update that fails half way changes nothing, and the service goes on"
programs_there > "$kept/programs.txt"
start_window
refused "$fails" fails
grep -q 'asya-drived.exe' "$kept/fails.log" || fail "it failed before anything was copied"
programs_there | diff "$kept/programs.txt" - || fail "the programs are not as they were"
nothing_beside
[[ $(version_there) == "$now" && -s $menu ]] || fail "Windows doesn't know it as before"
service_as_before fails
untouched

say "an update that is refused, as the folder is in use, changes nothing either"
hold "$place/asya-drive.png"
refused "$setup" in-use
let_go
programs_there | diff "$kept/programs.txt" - || fail "the programs are not as they were"
service_as_before in-use

say "a second Setup during the first changes nothing"
install "$setup" first &
first=$!
within 60 "the first Setup copies" grep -q 'Dest filename' "$kept/first.log"
refused "$setup" second
wait "$first" || fail "the first Setup failed"
same_programs
nothing_beside
service_as_before first

say "goes on after an update that the computer's end cut off"
cli quit
within 60 "the service has ended" ended asya-drived
mv "$place" "$place.before1"
set_aside "$place.before1"
mkdir "$place"
cp "$place.before1/asya-drive.files" "$place/"
echo half > "$place/Qt6Core.dll"
echo half > "$place/is-ABCDE.tmp"
echo theirs > "$place/theirs.txt"
install "$setup" after-the-end
grep -q 'the version before comes back first' "$kept/after-the-end.log" || fail "it didn't see what was cut off"
[[ $(cat "$place/theirs.txt") == theirs ]] || fail "somebody's file in the half folder is gone"
rm "$place/theirs.txt"
same_programs
nothing_beside

say "a version that is complete stays when the one before still seems to count"
cp -R "$place" "$place.before1"
set_aside "$place.before1"
echo older > "$place.before1/Qt6Core.dll"
install "$setup" complete
grep -q 'cut off when it was complete' "$kept/complete.log" || fail "the older version came back"
same_programs
nothing_beside

say "a folder that is left and in use is in nobody's way"
mkdir "$place.before1"
echo older > "$place.before1/Qt6Core.dll"
hold "$place.before1/Qt6Core.dll"
install "$setup" left-over
same_programs
[[ -e $place.before1/Qt6Core.dll && ! -e $place.before2 ]] || fail "not only the file in use is left"
let_go
install "$setup" left-over-gone
nothing_beside

say "is updated also when Windows has forgotten it"
reg.exe delete "HKCU\\$entry" /f
install "$setup" forgotten
[[ $(version_there) == "$now" ]] || fail "Windows doesn't know it again"
same_programs
cli accounts

# As if the computer had gone off when the new version was there and the one before still counted.
cp -R "$place" "$place.before1"
set_aside "$place.before1"
cp "$place/asya-drive.files" "$kept/"
say "is removed while it runs: accounts and files stay, what is Windows' is as before"
start_window
other='AsyaDrive!S-1-5-21-1-2-3-1001!somebody-else'
reg.exe add "$folders\\AsyaDrive!$user!left-over\\UserSyncRoots" /v "$user" /t REG_SZ /d 'C:\nowhere' /f
reg.exe add "$folders\\$other" /f
remove remove
within 60 "the program's folder is gone" is_gone
nothing_beside
ended asya-drived || fail "the service still runs"
ended asya-drive || fail "the window is still open"
[[ ! -e $menu ]] || fail "it is still in the Start menu"
if has_key "HKCU\\$entry"; then fail "Windows thinks it is installed"; fi
if has_key "HKCU\\$toasts"; then fail "the name for notifications is left"; fi
if has_value "HKCU\\$login" 'Asya Drive'; then fail "it would be started at login"; fi
if has_key "$folders\\AsyaDrive!$user!left-over"; then fail "a folder is left in Explorer's list"; fi
has_key "$folders\\$other" || fail "another user's folder is gone from Explorer's list"
reg.exe delete "$folders\\$other" /f
[[ $(cat "$data/asya-drive-test.txt") == mine ]] || fail "the user's data is gone"
[[ -e $data/start-at-login ]] || fail "it is not kept that the service started at login"
untouched

say "is removed with the accounts, when that is asked for"
# After a first installation that was cut off, with a file of somebody else's in it and without.
mkdir "$place"
cp "$kept/asya-drive.files" "$place/"
echo half > "$place/Qt6Core.dll"
echo theirs > "$place/theirs.txt"
refused "$setup" first-half-foreign
[[ -e $place/Qt6Core.dll && $(cat "$place/theirs.txt") == theirs ]] || fail "that folder was changed"
rm "$place/theirs.txt"
install "$setup" again
same_programs
reg.exe query "HKCU\\$login" /v 'Asya Drive' | grep -F "\"$(cygpath -w "$place/asya-drived.exe")\"" ||
  fail "starting at login did not come back"
[[ ! -e $data/start-at-login ]] || fail "what was kept of starting at login is not used up"

say "starting at login stays off when the user turned it off"
reg.exe delete "HKCU\\$login" /v 'Asya Drive' /f
# As an older version leaves it, which does not know the file: the user has decided since.
touch "$data/start-at-login"
install "$setup" login-off
if has_value "HKCU\\$login" 'Asya Drive'; then fail "an update turned on starting at login"; fi
[[ ! -e $data/start-at-login ]] || fail "what was kept of starting at login is still there"
remove login-off-removed
within 60 "the program's folder is gone" is_gone
[[ ! -e $data/start-at-login ]] || fail "it is kept as on, and it was off"
install "$setup" login-off-again
if has_value "HKCU\\$login" 'Asya Drive'; then fail "installing again turned on starting at login"; fi
# Switched off in the Task Manager: the entry stays, and another one says so.
approved='Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
reg.exe add "HKCU\\$login" /v 'Asya Drive' /t REG_SZ /d "\"$(cygpath -w "$place/asya-drived.exe")\"" /f
reg.exe add "HKCU\\$approved" /v 'Asya Drive' /t REG_BINARY /d 030000000102030405060708 /f
remove task-manager
within 60 "the program's folder is gone" is_gone
[[ ! -e $data/start-at-login ]] || fail "it is kept as on, and the Task Manager had it off"
if has_value "HKCU\\$approved" 'Asya Drive'; then fail "the Task Manager's entry is left"; fi
install "$setup" task-manager-again
if has_value "HKCU\\$login" 'Asya Drive'; then fail "installing again turned on starting at login"; fi
cli accounts
# The uninstaller's own first question starts the service then.
cli quit
within 60 "the service has ended" ended asya-drived
cmdkey.exe /generic:io.github.dogusp.AsyaDrive/test /user:test /pass:made-up > /dev/null
cmdkey.exe /list | grep -F 'io.github.dogusp.AsyaDrive/' > /dev/null || fail "Windows didn't save the sign-in of the test"
remove all /REMOVEDATA
within 60 "the program's folder is gone" is_gone
ended asya-drived || fail "the service still runs"
within 10 "the data is gone" test ! -e "$data"
if cmdkey.exe /list | grep -F 'io.github.dogusp.AsyaDrive/'; then fail "a saved sign-in is left"; fi
untouched
rm -r "${HOME:?}/OneDrive - Test" "${HOME:?}/Documents/asya-drive-test"
echo "nothing is left, and no file is gone"
