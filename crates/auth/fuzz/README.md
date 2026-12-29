# Fuzz targets of `asya-drive-auth`

| Target | Input |
| --- | --- |
| `redirect_request` | the head of a request to the loopback sign-in listener, and the same bytes as a pasted redirect address |
| `oauth_json` | any answer of a token or device code endpoint, and ID tokens; an error is checked to hold no secret that was sent |

Run from this folder, with the nightly toolchain and `cargo-fuzz`:

```bash
cargo +nightly fuzz run redirect_request -- -max_total_time=120
cargo +nightly fuzz run oauth_json -- -max_total_time=120
```

This folder is a workspace of its own, so the project's `cargo test --workspace` does not build
it. The same entry points (`asya_drive_auth::fuzzing`) also run under `proptest` in
`../tests/fuzz_entry_points.rs`, which `cargo test` does run. What Microsoft adds to these answers is
fuzzed in `crates/onedrive/fuzz` (`microsoft_json`).
