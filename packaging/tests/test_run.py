# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests of packaging/run.sh: how it reads the screen's switch, what it gives its containers, and
that none is left however it ends. A stand-in plays podman: they need no podman, no container, no
network and no display.

Run: python3 -I -m unittest discover -s packaging/tests -p 'test_*.py'
"""

import os
import re
import signal
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

RUN = Path(__file__).resolve().parents[1] / "run.sh"
INSIDE = "/opt/asya-drive/display/wayland-0"

# Plays podman, in the folder $FAKE_PODMAN: every call is a line of `calls`, and a container is a
# file of its name in `running` for as long as it lives. A file in the folder changes what it does:
#   refuse-build   building an image fails
#   hang-build     building an image goes on until it is told to end
#   hang-run       a container that builds packages runs until it is removed, as real ones do, whose
#                  first process takes no notice of a signal
#   late-run       the same, but the container appears only a second after the command was told to
#                  end
#   hang-exec      a command in a running container goes on for as long as the container
PODMAN = r"""#!/bin/bash
folder=$FAKE_PODMAN
command=$1
echo "$*" >>"$folder/calls"
shift
name= detach=
while [ $# -gt 0 ]; do
    case "$1" in
        --name) name=$2; shift ;;
        --detach) detach=1 ;;
        --time) shift ;;
        asya-drive-package-*) [ "$command" = run ] || names+=("$1") ;;
    esac
    shift
done
lives() {
    while [ -e "$folder/running/$1" ]; do sleep 0.05; done
    exit 137
}
case "$command" in
    build)
        [ ! -e "$folder/refuse-build" ] || exit 3
        if [ -e "$folder/hang-build" ]; then
            echo "$$" >"$folder/build"
            exec -a podman sleep 60
        fi
        ;;
    run)
        if [ -n "$detach" ]; then
            touch "$folder/running/$name"
            exit 0
        fi
        if [ -e "$folder/late-run" ]; then
            trap 'told=1' TERM
            touch "$folder/waiting"
            until [ -n "${told:-}" ]; do sleep 0.05; done
            sleep 1
        fi
        trap '' INT TERM
        touch "$folder/running/$name"
        if [ -e "$folder/hang-run" ] || [ -e "$folder/late-run" ]; then
            lives "$name"
        fi
        rm "$folder/running/$name"
        ;;
    exec)
        if [ -e "$folder/hang-exec" ]; then
            trap '' INT TERM
            touch "$folder/executing"
            lives "${names[0]}"
        fi
        ;;
    rm)
        for name in "${names[@]}"; do rm -f "$folder/running/$name"; done
        ;;
esac
"""


def wait_until(what: str, done, seconds: float = 30.0) -> None:
    deadline = time.monotonic() + seconds
    while not done():
        if time.monotonic() > deadline:
            raise AssertionError(f"timed out waiting until {what}")
        time.sleep(0.05)


def processes_naming(text: str) -> list[int]:
    """The processes with `text` in their command line."""
    found = []
    for folder in Path("/proc").iterdir():
        try:
            if folder.name.isdigit() and text.encode() in (folder / "cmdline").read_bytes():
                found.append(int(folder.name))
        except OSError:
            continue  # It ended meanwhile.
    return found


class Harness(unittest.TestCase):
    """run.sh with the stand-in first on its PATH and sources that are there already."""

    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory(prefix="asya-drive-run-tests-")
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.podman = self.folder / "podman"
        self.running = self.podman / "running"
        self.running.mkdir(parents=True)
        programs = self.folder / "bin"
        programs.mkdir()
        (programs / "podman").write_text(PODMAN)
        (programs / "podman").chmod(0o755)
        self.out = self.folder / "out"
        self.environment = {"PATH": f"{programs}:{os.environ['PATH']}", "LC_ALL": "C.UTF-8",
                            "FAKE_PODMAN": str(self.podman), "TMPDIR": str(self.folder)}

    def make_sources(self) -> None:
        (self.out / "sources").mkdir(parents=True)
        (self.out / "sources/VERSION").write_text("0.1.0\n")

    def tell(self, *names: str) -> None:
        for name in names:
            (self.podman / name).touch()

    def calls(self, command: str = "") -> list[str]:
        file = self.podman / "calls"
        lines = file.read_text().splitlines() if file.exists() else []
        return [line for line in lines if line.startswith(command)]

    def command(self, *arguments: str) -> list[str]:
        return ["bash", str(RUN), "--out", str(self.out), *arguments]

    def run_to_its_end(self, *arguments: str, **environment: str) -> subprocess.CompletedProcess:
        return subprocess.run(self.command(*arguments), capture_output=True, text=True, timeout=60,
                              env={**self.environment, **environment}, check=False)

    def start(self, *arguments: str) -> subprocess.Popen:
        # A process group of its own, as a terminal gives a command: Ctrl+C reaches all of it.
        process = subprocess.Popen(self.command(*arguments), env=self.environment,
                                   stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL, process_group=0)
        self.addCleanup(self.stop, process)
        return process

    def stop(self, process: subprocess.Popen) -> None:
        if process.poll() is None:
            process.terminate()
        process.wait(30)

    def nothing_is_left(self, pid: int) -> None:
        """No container, no process that knows this run's containers, no file of its own."""
        wait_until("no container is left", lambda: not list(self.running.iterdir()))
        wait_until("no process is left", lambda: not processes_naming(f"-{pid}\0"))
        # The last thing the watcher does, as `rm`: a process that no longer names the containers.
        wait_until("its folder is gone",
                   lambda: not list(self.folder.glob("asya-drive-packages-run.*")))


class Screen(Harness):
    """The switch is judged before anything is made or started."""

    def refused(self, says: str, **environment: str) -> None:
        result = self.run_to_its_end("fedora", **environment)
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn(says, result.stderr)
        self.assertEqual(self.calls(), [])
        self.assertFalse(self.out.exists())

    def test_an_unknown_value_is_refused(self):
        for value in ("", "hidden", "Visible", "1"):
            with self.subTest(value):
                self.refused(f"ASYA_DRIVE_TEST_SCREEN is '{value}'", ASYA_DRIVE_TEST_SCREEN=value)

    def test_visible_without_a_desktop_is_refused(self):
        self.refused("WAYLAND_DISPLAY is not set", ASYA_DRIVE_TEST_SCREEN="visible")
        self.refused("XDG_RUNTIME_DIR", ASYA_DRIVE_TEST_SCREEN="visible",
                     WAYLAND_DISPLAY="wayland-0")
        self.refused(f"no Wayland socket at {self.folder}/wayland-0",
                     ASYA_DRIVE_TEST_SCREEN="visible", WAYLAND_DISPLAY="wayland-0",
                     XDG_RUNTIME_DIR=str(self.folder))
        odd = self.folder / "a:b"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(odd))
            self.refused("':'", ASYA_DRIVE_TEST_SCREEN="visible", WAYLAND_DISPLAY=str(odd))

    def test_hidden_containers_get_no_display(self):
        self.make_sources()
        result = self.run_to_its_end("fedora", "flatpak", WAYLAND_DISPLAY="wayland-0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.calls("run")), 3)
        for call in self.calls():
            self.assertNotIn("SCREEN", call)
            self.assertNotIn("wayland", call)

    def test_visible_containers_get_the_desktops_socket(self):
        self.make_sources()
        desktop = self.folder / "wayland-7"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(desktop))
            result = self.run_to_its_end("fedora", "flatpak", ASYA_DRIVE_TEST_SCREEN="visible",
                                         WAYLAND_DISPLAY="wayland-7",
                                         XDG_RUNTIME_DIR=str(self.folder))
        self.assertEqual(result.returncode, 0, result.stderr)
        told = f"--env ASYA_DRIVE_TEST_SCREEN=visible --env ASYA_DRIVE_DESKTOP_DISPLAY={INSIDE}"
        mounted = f"--volume {desktop}:{INSIDE}:ro"
        build, test, flatpak = self.calls("run")
        # The .rpm is built where no window opens.
        self.assertNotIn("SCREEN", build)
        for call in (test, flatpak):
            self.assertIn(told, call)
            self.assertIn(mounted, call)
        self.assertIn(told, self.calls("exec")[-1])


class Containers(Harness):
    def test_a_run_names_and_limits_every_container_and_leaves_none(self):
        self.make_sources()
        process = self.start("fedora", "debian13", "flatpak")
        self.assertEqual(process.wait(60), 0)
        limits = {}
        for call in self.calls("run"):
            words = call.split()
            limits[words[words.index("--name") + 1]] = int(words[words.index("--timeout") + 1])
        pid = process.pid
        self.assertEqual(set(limits), {
            f"asya-drive-package-{name}-{pid}" for name in (
                "build-fedora", "test-fedora", "build-debian13", "test-debian13", "build-flatpak")})
        for name, seconds in limits.items():
            # Longer than CI gives a whole target (packages.yml), and never without an end.
            self.assertGreaterEqual(seconds, 4 * 3600 if "-build-" in name else 1800)
            self.assertLessEqual(seconds, 24 * 3600)
        self.nothing_is_left(pid)
        for target in ("fedora", "debian13", "flatpak"):
            self.assertTrue((self.out / target / "SHA256SUMS").exists())

    def test_the_appimage_is_built_without_a_network_and_tried_on_another_system(self):
        self.make_sources()
        result = self.run_to_its_end("appimage")
        self.assertEqual(result.returncode, 0, result.stderr)
        bases = [re.search(r"--build-arg BASE=(\S+)", call)[1] for call in self.calls("build")]
        self.assertEqual(len(bases), 2)
        self.assertIn("rockylinux@sha256:", bases[0])
        self.assertIn("debian", bases[1])
        build, test = self.calls("run")
        self.assertIn("--network=none", build)
        self.assertNotIn("--privileged", build)
        # It mounts itself, and is given nothing that it could change.
        self.assertIn("--privileged", test)
        self.assertIn(f"--volume {self.out}/appimage:/packages:ro", test)
        self.assertTrue(test.endswith("/tests/appimage_checks.py 0.1.0"), test)

    def test_a_step_that_fails_ends_the_run(self):
        self.make_sources()
        self.tell("refuse-build")
        process = self.start("fedora", "flatpak")
        self.assertEqual(process.wait(60), 3)
        self.assertEqual(self.calls("run"), [])
        self.nothing_is_left(process.pid)

    def ends(self, target: str, begun, how) -> None:
        """Starts a run, stops it with `how` once `begun`, and looks at what is left."""
        self.make_sources()
        process = self.start(target)
        wait_until("the step runs", begun)
        how(process)
        status = process.wait(30)
        self.assertNotEqual(status, 0)
        if how is not self.kill:
            self.assertEqual(status, 130)
        self.nothing_is_left(process.pid)
        self.assertGreater(len(self.calls("rm")), 0)

    @staticmethod
    def ctrl_c(process: subprocess.Popen) -> None:
        os.killpg(process.pid, signal.SIGINT)

    @staticmethod
    def terminate(process: subprocess.Popen) -> None:
        process.send_signal(signal.SIGTERM)

    @staticmethod
    def close_the_terminal(process: subprocess.Popen) -> None:
        process.send_signal(signal.SIGHUP)

    @staticmethod
    def kill(process: subprocess.Popen) -> None:
        process.kill()

    def one_is_running(self) -> bool:
        return bool(list(self.running.iterdir()))

    def test_ctrl_c_ends_the_flatpaks_container(self):
        self.tell("hang-run")
        self.ends("flatpak", self.one_is_running, self.ctrl_c)

    def test_being_told_to_end_ends_a_package_build(self):
        self.tell("hang-run")
        self.ends("fedora", self.one_is_running, self.terminate)

    def test_a_closed_terminal_ends_a_package_build(self):
        self.tell("hang-run")
        self.ends("debian13", self.one_is_running, self.close_the_terminal)

    def test_a_killed_run_ends_its_container(self):
        self.tell("hang-run")
        self.ends("flatpak", self.one_is_running, self.kill)

    def test_a_container_that_appears_late_is_removed_too(self):
        self.tell("late-run")
        self.ends("fedora", (self.podman / "waiting").exists, self.ctrl_c)

    def test_ctrl_c_ends_the_tests_of_an_installed_package(self):
        self.tell("hang-exec")
        self.ends("fedora", (self.podman / "executing").exists, self.ctrl_c)

    def an_image_build_ends(self, how) -> None:
        self.tell("hang-build")
        started = self.podman / "build"
        self.ends("fedora", lambda: started.exists() and started.read_text().endswith("\n"), how)
        pid = started.read_text().strip()
        wait_until("the build is gone", lambda: not Path(f"/proc/{pid}").exists())

    def test_ctrl_c_ends_the_building_of_an_image(self):
        self.an_image_build_ends(self.ctrl_c)

    def test_a_killed_run_ends_the_building_of_an_image(self):
        self.an_image_build_ends(self.kill)


if __name__ == "__main__":
    unittest.main()
