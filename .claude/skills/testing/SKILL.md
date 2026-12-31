---
name: testing
description: How Asya Drive is tested: unit, integration with recorded fixtures, property and fuzz tests, live tests against test accounts, and running the app. Read before writing tests, before the build and before claiming anything works.
---

# Testing

Nothing is "done" until it ran. Report real results, with output when something fails.

**Write first, build once** (`CLAUDE.md`, "How to work"): agents write tests and never run them. The
commands below are the main session's, in the build that starts when the owner says so. Until it was
green, the state is "not built".

## Layers
| Layer | What | Command |
| --- | --- | --- |
| Unit | each crate's logic, no network, no Qt | `cargo test --workspace` |
| Integration | provider clients against recorded responses (`wiremock`), crates together | `cargo test --workspace` |
| Property | invariants with random input (`proptest`) | part of `cargo test`; more cases with `PROPTEST_CASES=10000` |
| Fuzz | parsers of untrusted input (`cargo fuzz`) | `cargo +nightly fuzz run <target> -- -max_total_time=120` |
| Live | real provider, test accounts only | per provider crate: `ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture --skip live_browser_sign_in --test-threads=1`, then the same with `work`; Google's in `-p asya-drive-gdrive` with `google`; the engine's in `-p asya-drive-engine` (below) |
| App | the daemon and the window, run and used | `cargo run -p asya-drived`, `cargo run -p asya-drive` on GNOME and KDE Plasma |

Property tests take new random courses in every run, unless `PROPTEST_RNG_SEED` names them. GitHub's runs for a push and the
runs before a release use `PROPTEST_RNG_SEED=1`; the runs at night (`schedule` in `ci.yml` and `ports.yml`) use their run number.
What a night finds is looked at the next day: a fault of the program is mended, the course becomes a fixed test
(docs/DEVELOPMENT.md, "Random courses").

The build, in this order, never two cargo runs in one target folder at once:
1. `cargo check --workspace --all-targets --keep-going --locked`: mend all errors in bulk, repeat until
   there are none. Crates that depend on a broken one are only checked in the next round.
2. `cargo clippy --workspace --all-targets --keep-going --locked -- -D warnings`: mend in bulk.
3. `cargo test --workspace --locked --no-fail-fast`, once. After a mend, only what failed and what the
   mend touched.
4. Run the program itself ("Running the app").

Before a commit of code also `cargo fmt --all --check` and
`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`; one green build serves all the
commits made from it. At the end of a milestone, once: `PROPTEST_CASES=10000`, long fuzzing and the
GNOME, KDE and X11 runs. When `.claude/hooks/` changed:
`python3 -I -m unittest discover -s .claude/hooks -p 'test_*.py'`. When a test account is configured, the live tests too.

## Live tests
Live tests are not optional (the owner's rule, 2026-12-15): a change to a provider client, sign-in
or the sync engine is done only after they ran green against the test accounts. Without the
accounts the work is "waiting for live tests", never "done".

- Marked `#[ignore]` and gated on `ASYA_DRIVE_LIVE=1`, so public CI and contributors without accounts
  skip them. That is the only skipping there is: for a change that needs them they always run.
- They use **test accounts only**; the refresh token is read from the Secret Service. Account
  details are never written in the repository.
- `ASYA_DRIVE_LIVE_ACCOUNT` (`personal` or `work` for `crates/onedrive`, `google` for `crates/gdrive`, any of them for
  `crates/engine`)
  names the test account; with `ASYA_DRIVE_LIVE=1` and without the right one every live test fails
  saying so. Run them once per account, each crate with `-p`, never the whole workspace.
- `--test-threads=1`: the tests of one account share its stored refresh token, and every refresh
  rotates it. Two programs with live tests of one account wait for each other by themselves.
- `--nocapture`, always: the tests print what they learned, and cargo hides it when they pass. They
  print codes, counts and ids, never a name, a token or a provider's own words (`tests/live/told.rs`).
- The first time for each account, sign in interactively: `ASYA_DRIVE_LIVE=1
  ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-onedrive --test live -- --ignored --nocapture
  --exact live_browser_sign_in` prints the sign-in address and waits up to 10 minutes for the browser; it
  stores the refresh token and the identity in the Secret Service (`secret-tool`, attributes
  `application=asya-drive-live-tests account=… item=…`). The other runs skip it
  (`--skip live_browser_sign_in`). `crates/onedrive/tests/live.rs` has the details.
- Google's need a client ID and secret of the test account's own in the Secret Service as well, and
  skip the interactive tests with `--skip live_sign_in`: the commands are at the top of
  `crates/gdrive/tests/live.rs`.
- The engine's (`crates/engine/tests/live.rs`) sync a real drive with real folders, one computer or two:
  `ASYA_DRIVE_LIVE=1 ASYA_DRIVE_LIVE_ACCOUNT=personal cargo test -p asya-drive-engine --test live --
  --ignored --nocapture --test-threads=1 --skip live_google`, then with `work`, then with `google` and without that
  `--skip`: what is called `live_google_…` is about Google alone. They use the sign-ins stored by `crates/onedrive`
  and `crates/gdrive`. Two of Google's print whether the run showed what they are for: read it.
  Run them for every change to `crates/engine`, `crates/sync`, `crates/state`, `crates/local` or a provider's
  writing side.
- **Every live test that writes, in all three crates, needs a drive marked by hand:** a folder called
  `Asya Drive may delete everything here` at the top. What the owner does by hand for each account is in
  `docs/DEVELOPMENT.md`, "The test accounts of the live tests". No test and no agent ever makes the marker. Without
  it, with a file directly at the top, with more than 1000 items or 1 GiB, they stop before changing anything. The rule is
  one file, `crates/onedrive/tests/live/test_drive.rs`, whose own tests run with every `cargo test`: a new live
  test that writes asks it first, and it is never loosened to get a test to run.
- Leave the account alone while the engine's tests run: a change outside their folder fails the test.
- `ASYA_DRIVE_LIVE_BIN_SEEN=1` says that a person looked into the work account's recycle bin and saw what one
  of the engine's three tests names that end with a deletion there (the top of `crates/engine/tests/live.rs`). Only a person who looked sets it, never an agent.
- They clean up what they create (folders and files) and tolerate leftovers from a crashed run.
- When no test account is available yet, say so in the report and keep going with fixtures.

## On the computer's own screen
The owner's rule (`CLAUDE.md`, "On the computer's own screen"). On this machine every test that opens a
window, and every trial run, is visible to the owner; `ASYA_DRIVE_TEST_SCREEN=visible` is always set:
`ASYA_DRIVE_TEST_SCREEN=visible cargo test --workspace --locked --no-fail-fast`. CI leaves it unset and
stays hidden (`offscreen`, `--virtual`, `--headless`, Xvfb).

- The switch knows `visible` and "not set"; anything else, or `visible` without a Wayland desktop or
  without the compositor, is an error. Never run the tests hidden here instead.
- A test that starts a window or a display reads the switch through the helper of its place; it never
  sets `offscreen`, `--virtual`, `--headless` or Xvfb on its own:
  - Rust, `app/tests/support/screen.rs`: `screen::place(&mut command, size)` before the window's
    program starts. One nested KWin per test program, shared by its tests, gone when it ends.
    It also gives the window an environment made from nothing, with a home and XDG folders of its
    own: keep the `Home` it returns until the program has ended.
  - The desktop tests' containers, `tools/desktop-tests/scripts/screen.py`; the package checks,
    `packaging/tests/screen.py`. A container gets the desktop's Wayland socket and nothing else.
- **Tell the owner before a run** how many windows come: `cargo test --workspace` opens four nested
  displays one after another (`qt_messages`, `single_instance`, `window`, then the QML tests);
  `tools/desktop-tests/run.sh` one each for GNOME, KDE (which closes and opens again once) and X11,
  then 11 Asya Drive windows one after another for systemd. They must stay uncovered, the screen
  unlocked, and the owner's pointer and keyboard out of them (`docs/DEVELOPMENT.md`, "A visible
  screen for the tests").
- Keys and clicks go to the test's own window or nested display only. If that is not certain, the
  owner is asked before the run.
- Made-up data only: a private bus, temporary `HOME` and `XDG_*` folders, fake accounts. Live tests use the
  test accounts.
- Before many windows open, say about how many and for how long; lower the number at the same time
  (`--test-threads`) rather than skip any.
- Afterwards close everything, and report what was seen and where it ran.

## Recording fixtures
Capture a real response once from a test account, then scrub it: tokens, tenant and user ids, names,
addresses, file names and content become placeholders. Commit only scrubbed fixtures.

## Running the app
Build and run it on the owner's Fedora machine, on GNOME and KDE Plasma (Wayland first, X11 when
the change touches windows or input), natively and, for packaging or portal changes, in Flatpak.
Exercise the changed screens with mouse and keyboard, in light and dark, on the real screen, and say
what you saw and where it ran. Daemon changes are also run without a window and tray. Screenshots go to a scratch folder, not
the repository.

`tools/desktop-tests/run.sh` (its README says how) runs the window on GNOME Shell and KWin in
rootless containers with real key events, light and dark (their displays as windows on the desktop here,
see above), and checks the systemd unit and D-Bus
activation under dbus-broker; run it at the end of every milestone, and report its counts. It does not replace a
run on the owner's own session for what a container cannot show (a live portal change, a screen
reader).

## Never
Never weaken an assertion or ignore a test to make it pass; fix the cause. Never run tests against a
personal account with real data.
