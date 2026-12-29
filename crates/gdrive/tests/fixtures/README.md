# Recorded answers of Google Drive

Answers of the Drive API v3 and of the token endpoint, in the shapes of Google's reference
(<https://developers.google.com/workspace/drive/api/reference/rest/v3>), written by hand from it on
2026-12-29: no account was connected yet. Every id, name and address is made up. When the live tests
have run, each file is compared with a real answer and corrected here, scrubbed.

| File | Request |
| --- | --- |
| `about.json` | `GET /drive/v3/about` |
| `root.json` | `GET /drive/v3/files/root` |
| `start-page-token.json` | `GET /drive/v3/changes/startPageToken` |
| `files-page-1.json`, `files-page-2.json` | `GET /drive/v3/files` |
| `changes-page.json` | `GET /drive/v3/changes` |
| `generated-ids.json` | `GET /drive/v3/files/generateIds` |
| `error-*.json` | errors, from the guide "Resolve errors" |
| `token-refresh.json`, `token-error-invalid-grant.json` | `POST https://oauth2.googleapis.com/token`, from the guide for desktop apps; the ID tokens, which hold the request's `nonce`, are made in `tests/signing_in.rs` |
