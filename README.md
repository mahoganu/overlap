# overlap

Two organizations find the records they share and swap agreed columns for those records only, without revealing anything else about the records they do not share (each learns the other's row count rounded up to a power of two).

- Matching: RFC 9497 OPRF (ristretto255-SHA512, `voprf` crate), tags in both directions in one padded batch, a deterministic cascade over linkage keys, and a pair-list hash both sides compare. Each side sends payload only for rows its own computation matched.
- Session: X25519 + pre-shared secret (Noise NNpsk-style), XChaCha20-Poly1305 frames, Padmé padding, a secret that rotates after every run and heals a run cut short.
- Transport: one numbered mailbox; backends are a shared folder, SFTP (OpenSSH), or `overlap mailbox-server`.

## Status

- `crates/core`: done, 31 tests (`cargo test -p overlap-core`).
- `crates/cli`: done (`init`, `invite`, `accept`, `check`, `run`, `mailbox-server`); checked end to end over a folder and the HTTP server.
- `crates/web` (WebAssembly bindings) and `xtask` (single-file HTML build): not written yet.

Run `cargo run -p overlap -- --help` for usage. Synthetic test files are in `examples/`.
