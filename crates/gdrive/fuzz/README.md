# Fuzz target of `asya-drive-gdrive`

| Target | Input |
| --- | --- |
| `drive_items` | any page of a listing or of the change log, any item, account and error answer of Google Drive; as text, a `Content-Range`, a session's `Range` and a stored cursor; what parses is checked against what the parsers guarantee (one root, folders, names, link files); also any answer of the token endpoint, with its ID token, and any file on the disk that may be a link file |

Run from this folder, with the nightly toolchain and `cargo-fuzz`:

```bash
cargo +nightly fuzz run drive_items corpus/drive_items seeds/drive_items -- -max_total_time=120
```

`seeds/drive_items/` holds the fixtures of `../tests/fixtures/` with `ROOT` as the root's id, which is
the one the target reads them with, and a link file. New inputs go to `corpus/`, which is not kept in the repository.

This folder is a workspace of its own, so the project's `cargo test --workspace` does not build it.
The same entry point (`asya_drive_gdrive::fuzzing`) also runs under `proptest` in
`../tests/fuzz_entry_points.rs`, which `cargo test` does run.
