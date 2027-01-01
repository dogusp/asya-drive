#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Takes the pictures of the README and the guide, `docs/pictures`: the real window with accounts that
are made up from beginning to end, light and dark.

    cargo build --locked -p asya-drive --features dev-unchecked-daemon
    cargo build --locked -p asya-drive --example fake_daemon
    python3 -I tools/pictures/pictures.py --keys path/to/kwin-key [scene ...]

Every picture has a display of its own: a nested KWin on your Wayland desktop, with a private bus, an
empty home and the stand-in daemon of the tests, so nothing of yours is read, shown or changed. They
open a few at a time and close by themselves, in less than half a minute in all. Needs KWin, dbus-run-session, python3-gobject and
python3-pillow; `kwin-key` is built from `tools/desktop-tests/kwin-key` as `kde.Containerfile` does it.
"""

import argparse
import concurrent.futures
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[2]
APP_ID = "io.github.dogusp.AsyaDrive"
DISPLAY = (1000, 760)
AT_ONCE = 4

# Three accounts that sync, with nothing to complain about.
ORDINARY = """
d accounts Personal Work Google_Drive
d folder 1 /home/alex/OneDrive
d both-ways 1 on
d folder 2 /home/alex/Work
d both-ways 2 on
d folder 3 /home/alex/Google_Drive
d both-ways 3 on
d files-of 1 opened 12 36 1200 3 210
d activity 1 example
"""

# The work account with two libraries of its organisation; they are the accounts 4 and 5.
LIBRARIES = ORDINARY + """
d library 2 Marketing Documents /home/alex/Contoso/Marketing_-_Documents
d both-ways 4 on
d library 2 Finance Invoices /home/alex/Contoso/Finance_-_Invoices
d both-ways 5 on
d files-of 4 opened 2 64 5300 2 210
d activity 4 team
"""

# A click on the first account, then the pointer out of the way: who uses the mouse sees no focus rings.
CLICK = "k click:200,175 park\ns 400\n"

# `d` tells the stand-in daemon something (app/tests/support/fake_accounts.rs), `start` opens the
# window, `k` types and clicks, `s` waits so many milliseconds, and `v` fails unless the window says it
# shows this page. The picture is taken at the end.
SCENES = {
    "main-window": ORDINARY + "start\n" + CLICK + "v Account",
    "choose-folders": ORDINARY + "start\n" + CLICK + "d page choose_folders 1\ns 900\nv ChooseFolders\nk down down space\ns 700",
    "files-here": ORDINARY + "d kept 1 Music Photos/Summer\nstart\n" + CLICK + "k click:400,368 park\ns 900\nv FilesHere",
    "conflicts": ORDINARY + "start\n" + CLICK + "d conflicts 1 2\nd page conflicts 1\ns 1200\nv Conflicts",
    "safety-stop": ORDINARY + "start\n" + CLICK + "d stop 1 remote limit 120\nd page safety_stop 1\ns 1200\nv SafetyStop",
    "settings": ORDINARY + "start\n" + CLICK + "d page settings\ns 900\nv Settings",
    "library": LIBRARIES + "start\nk click:200,290 park\ns 900\nv Account",
    "add-library": LIBRARIES + "start\nk click:200,366 park\ns 1200\nv AddAccount",
    "first-start": "d providers two\nstart\ns 700\nv Welcome",
    "add-account": "d providers two\n" + ORDINARY + "start\n" + CLICK + "k ctrl+n\ns 900\nv AddAccount",
}

BUS = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={path}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*"/><allow own="*"/><allow receive_sender="*"/></policy>
</busconfig>
"""


def outside(arguments, scene, theme):
    """Starts one display and what is in it, and clears both away. The error, or None."""
    place = pathlib.Path(tempfile.mkdtemp(prefix="asya-drive-pictures-"))
    try:
        home = place / "home"
        for folder in (place / "run", home, home / ".config"):
            folder.mkdir(mode=0o700)
        (home / ".config/kwinrc").write_text("[Windows]\nFocusStealingPreventionLevel=0\nPlacement=Centered\n")
        # The frame is the desktop's, so it is told the theme too.
        colours = pathlib.Path(f"/usr/share/color-schemes/Breeze{theme.capitalize()}.colors")
        if colours.exists():
            shutil.copyfile(colours, home / ".config/kdeglobals")
        # And it finds the window's icon where packages put it.
        for source, target in (
            (f"packaging/desktop/{APP_ID}.desktop", "applications"),
            (f"packaging/icons/{APP_ID}.svg", "icons/hicolor/scalable/apps"),
        ):
            folder = home / ".local/share" / target
            folder.mkdir(parents=True)
            shutil.copy(ROOT / source, folder)
        (place / "bus.conf").write_text(BUS.format(path=place / "bus"))
        kept = ("PATH", "LANG", "USER", "LOGNAME")
        environment = {name: value for name, value in os.environ.items() if name in kept}
        environment.update(
            HOME=str(home),
            XDG_RUNTIME_DIR=str(place / "run"),
            XDG_CURRENT_DESKTOP="KDE",
            KWIN_WAYLAND_NO_PERMISSION_CHECKS="1",
            KWIN_SCREENSHOT_NO_PERMISSION_CHECKS="1",
            QT_FORCE_STDERR_LOGGING="1",
        )
        host = os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
        command = ["dbus-run-session", "--config-file", str(place / "bus.conf"), "--"]
        command += [sys.executable, "-I", __file__, "--inside", host, theme]
        command += ["--window", arguments.window, "--daemon", arguments.daemon]
        command += ["--keys", arguments.keys, "--out", arguments.out, scene]
        with open(place / "log", "w+", encoding="utf-8") as log:
            process = subprocess.Popen(
                command, env=environment, stdout=log, stderr=log, start_new_session=True
            )
            try:
                status = process.wait(timeout=60)
            except subprocess.TimeoutExpired:
                status = "nothing after 60 seconds"
            finally:
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            log.seek(0)
            return None if status == 0 else f"{scene} {theme}: {status}\n{log.read()[-3000:]}"
    finally:
        shutil.rmtree(place, ignore_errors=True)


def take(bus, path):
    """The active window with its frame, as KWin draws it."""
    from gi.repository import Gio, GLib
    from PIL import Image

    reader, writer = os.pipe()
    descriptors = Gio.UnixFDList.new()
    index = descriptors.append(writer)
    options = {
        "include-decoration": GLib.Variant("b", True),
        "include-shadow": GLib.Variant("b", False),
        "native-resolution": GLib.Variant("b", True),
    }
    answer, _ = bus.call_with_unix_fd_list_sync(
        "org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2", "CaptureActiveWindow",
        GLib.Variant("(a{sv}h)", (options, index)), None, 0, 10000, descriptors,
    )
    os.close(writer)
    about = answer[0]
    with os.fdopen(reader, "rb") as pipe:
        pixels = pipe.read(about["stride"] * about["height"])
    # QImage's 32-bit formats are blue first in memory, its RGBA8888 formats red first.
    order = "BGRA" if about["format"] in (4, 5, 6) else "RGBA"
    size = (about["width"], about["height"])
    picture = Image.frombuffer("RGBA", size, pixels, "raw", order, about["stride"], 1)
    path.parent.mkdir(parents=True, exist_ok=True)
    picture.save(path, optimize=True)


def inside(arguments):
    """One picture, on the bus and in the display made for it."""
    from gi.repository import Gio, GLib

    host, theme = arguments.inside
    scene = arguments.scenes[0]
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    socket = "wayland-pictures"
    programs = [subprocess.Popen([
        "kwin_wayland", "--wayland-display", host, "--socket", socket, "--width", str(DISPLAY[0]),
        "--height", str(DISPLAY[1]), "--no-lockscreen", "--no-global-shortcuts", "--no-kactivities",
    ])]
    os.environ["WAYLAND_DISPLAY"] = socket

    def ready():
        owned = bus.call_sync(
            "org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner",
            GLib.Variant("(s)", ("org.kde.KWin",)), None, 0, 5000,
        )[0]
        return owned and (pathlib.Path(os.environ["XDG_RUNTIME_DIR"]) / socket).exists()

    try:
        ends = time.monotonic() + 15
        while not ready():
            if time.monotonic() > ends:
                sys.exit("KWin did not start")
            time.sleep(0.1)
        daemon = subprocess.Popen(
            [arguments.daemon, arguments.window], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        programs.append(daemon)
        daemon.stdout.readline()

        def ask(line):
            daemon.stdin.write(line + "\n")
            daemon.stdin.flush()
            return daemon.stdout.readline().strip()

        def tell(line):
            answer = ask(line)
            if answer != "ok":
                sys.exit(f"{line}: {answer}")

        tell(f"settings appearance {theme}")
        for line in filter(None, SCENES[scene].splitlines()):
            what, _, rest = line.partition(" ")
            if what == "d":
                tell(rest)
            elif what == "start":
                programs.append(subprocess.Popen(
                    [arguments.window],
                    env=dict(os.environ, ASYA_DRIVE_DEV_UNCHECKED_DAEMON="1", QT_QPA_PLATFORM="wayland"),
                ))
                time.sleep(2)
            elif what == "k":
                subprocess.run([arguments.keys, *rest.split()], check=True)
            elif what == "v":
                view = ask("view")
                if f", {rest}, " not in view:
                    sys.exit(f"the window shows {view}, not {rest}; it called {ask('calls')}")
            elif what == "s":
                time.sleep(int(rest) / 1000)
            else:
                sys.exit(f"no such line: {line}")
        if programs[-1].poll() is not None:
            sys.exit("the window ended")
        take(bus, pathlib.Path(arguments.out) / f"{scene}-{theme}.png")
    finally:
        for program in reversed(programs):
            program.terminate()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", maxsplit=1)[0])
    parser.add_argument("scenes", nargs="*", metavar="scene", help=", ".join(SCENES))
    parser.add_argument("--window", default=str(ROOT / "target/debug/asya-drive"))
    parser.add_argument("--daemon", default=str(ROOT / "target/debug/examples/fake_daemon"))
    parser.add_argument("--keys", default="kwin-key", help="the program built from kwin-key.c")
    parser.add_argument("--out", default=str(ROOT / "docs/pictures"))
    parser.add_argument("--inside", nargs=2, help=argparse.SUPPRESS)
    arguments = parser.parse_args()
    unknown = [scene for scene in arguments.scenes if scene not in SCENES]
    if unknown:
        parser.error(f"no such scene: {', '.join(unknown)}")
    if arguments.inside:
        inside(arguments)
        return
    if "WAYLAND_DISPLAY" not in os.environ:
        parser.error("the pictures are taken on a Wayland desktop")
    arguments.keys = shutil.which(arguments.keys) or parser.error("kwin-key is not built: see --keys")
    arguments.keys = os.path.abspath(arguments.keys)
    # The daemon knows its own window by the path of its program, and gives a requested page to no other.
    arguments.window = os.path.realpath(arguments.window)
    arguments.daemon = os.path.realpath(arguments.daemon)
    arguments.out = os.path.abspath(arguments.out)
    jobs = [(scene, theme) for scene in arguments.scenes or SCENES for theme in ("light", "dark")]
    with concurrent.futures.ThreadPoolExecutor(AT_ONCE) as pool:
        errors = [error for error in pool.map(lambda job: outside(arguments, *job), jobs) if error]
    if errors:
        sys.exit("\n".join(errors))
    print(f"{len(jobs)} pictures in {arguments.out}")


if __name__ == "__main__":
    main()
