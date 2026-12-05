# overlap

Two organizations find the people they both serve, and swap the columns they agree on for those people only. Neither learns anything else about the other's records, apart from a row count rounded up to a power of two.

- **Matching:** RFC 9497 OPRF (ristretto255-SHA512, Meta's `voprf` crate). Tags flow in both directions in one padded batch. A cascade over linkage keys accepts only unambiguous matches, and both sides compare a hash of the pair list. Each side sends columns only for rows its own computation matched, so a dishonest partner cannot get data about people it does not already have.
- **Session:** X25519 plus the invitation's 256-bit secret (Noise NNpsk-style), XChaCha20-Poly1305 frames and Padmé padding. The secret rotates after every run, and a run cut short heals on the next one.
- **Transport:** one numbered mailbox, backed by a shared folder, an SFTP server, or `overlap mailbox-server`. Mailboxes only ever hold ciphertext.
- **No hand-written cryptography:** curves, hashes and ciphers come from RustCrypto, dalek and voprf.

The protocol is specified in [SPEC.md](SPEC.md).

## Two ways to use it

**Browser, for one-off exchanges.** Download `overlap.html` from a release, check it against the signed `SHA256SUMS`, and open it from disk. Nothing is installed or stored, and your file never leaves the page. Both sides need a mailbox server (an `https://` address, or one on your own machine).

**Command line, for recurring exchanges.** One binary per OS:

```sh
# inviter
overlap init clients.csv                 # writes exchange.json; edit purpose, keys, columns, mailbox
overlap invite exchange.json --token-out invitation.txt
# partner
overlap accept @invitation.txt their.csv # shows the terms, writes their exchange.json
overlap check exchange.json their.csv
# both, around the same time, and later from cron
overlap run exchange.json INPUT.csv results/
```

A browser party and a command-line party can exchange with each other over a mailbox server.

Mailbox locations: `https://host` (an `overlap mailbox-server`), a folder path both parties can reach, or `sftp://user@host/path`. SFTP uses OpenSSH with key authentication, and the host must already be in `known_hosts`.

## Build

```sh
cargo test --workspace
cargo build -p overlap --release                 # target/release/overlap
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
cargo run -p xtask -- web                        # dist/overlap.html (+ .sha256)
```

`web/tests/interop.ts` runs the built HTML's WebAssembly against the CLI through a mailbox server (see its header). CI runs it on every push. Tagging `v*` builds the binaries and the HTML, then signs `SHA256SUMS` with Sigstore.

## Layout

| path | contents |
|---|---|
| `crates/core` | protocol, matching, standardization, session; runtime-neutral |
| `crates/cli` | the `overlap` binary: commands, folder / SFTP / HTTP mailboxes, the mailbox server |
| `crates/web` | WebAssembly bindings for the browser app |
| `web/` | the page template and UI (`app.js`) |
| `xtask/` | builds the single-file HTML, pinning each inline script by hash in its CSP |
| `examples/` | two small synthetic tables that overlap |

## Known limits

- A partner can test whether specific people are in your table by including them in its own. The row bucket caps how many it can test, and the weak-key check refuses keys whose values could be enumerated.
- Each side learns which key matched for each of its own matched rows.
- A hosted mailbox sees both parties' IP addresses, timing and padded sizes. Use a folder, SFTP or a self-hosted server to avoid a third party.
- The SFTP backend has not yet been tested against a live server.
