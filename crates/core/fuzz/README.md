# Fuzz targets of `asya-drive-core`

| Target | Input |
| --- | --- |
| `account_file` | the account file, `$XDG_STATE_HOME/asya-drive/accounts.json`, which the daemon reads at every start |
| `newest_release` | GitHub's answer about the newest release (DESIGN §21), read when the user asks for it |

Besides not panicking, each checks a promise. `account_file`: whatever the parser reads, written again and
read back, is the same and needs no cleaning. `newest_release`: only what has the shape of a version or a
date gets through.

Run from this folder, with the nightly toolchain and `cargo-fuzz`:

```bash
cargo +nightly fuzz run account_file -- -max_total_time=120
cargo +nightly fuzz run newest_release -- -max_total_time=120
```

This folder is a workspace of its own, so the project's `cargo test --workspace` does not build
it. The same entry points (`asya_drive_core::fuzzing`) also run under `proptest` in
`../tests/fuzz_entry_points.rs`, which `cargo test` does run.
