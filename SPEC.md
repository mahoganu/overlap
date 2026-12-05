# overlap protocol, version 1

Two parties, the **inviter** (`i`) and the **acceptor** (`a`), each hold a table of people. They learn which rows they share under agreed linkage keys and swap agreed columns for those rows only. This document is the reference for `crates/core`; where they disagree, the code is wrong.

## Threat model

- Each party is honest-but-curious about the other's data, and may also run modified software. A modified partner must not obtain payload for a row whose key value it does not hold, and must not learn which keys matched for rows it does not share.
- The mailbox (server, folder or SFTP host) sees ciphertext, message sizes and timing. It may drop, replay, reorder or alter messages; every such change ends the run.
- Out of scope: a partner choosing its own inputs to test whether specific people are in your table (inherent to PSI; bounded by row buckets and the weak-key check), traffic analysis beyond padding, and a compromised endpoint.

What each side learns: the other's row count rounded up to a power of two (at least `minBucket`), and for each of its own matched rows which key matched. In count mode, one number: how many distinct key values the two tables share.

## Terms

JSON, compared byte for byte after canonicalization (object keys sorted, no whitespace):

| field | meaning |
|---|---|
| `v` | `1` |
| `purpose` | free text shown to the acceptor before consent |
| `mode` | `match` or `count` |
| `keys` | linkage keys in cascade order; each a list of fields from `first middle last dob ssn zip sex email phone` |
| `send.inviter`, `send.acceptor` | payload labels each side sends for matched rows |
| `minBucket` | lower bound on each side's padded row count |
| `minIntervalHours` | the CLI refuses a recurring run sooner than this |
| `allowWeakKeys` | accept keys under 29 bits of estimated entropy, or names-only keys |

Count mode uses exactly one key and sends no columns.

## Standardization (version 1)

Names: NFKD, drop combining marks, uppercase, keep A-Z, drop suffixes JR SR II III IV V, remove spaces. Dates: `YYYY-MM-DD`, from Y-M-D, M/D/Y or YYYYMMDD; years 1900 to the current year; 1900-01-01 and 1901-01-01 are placeholders. SSN: nine digits, excluding invalid areas (000, 666, 9xx), group 00, serial 0000, repeated digits and published examples. ZIP: first five digits. Sex: M or F. Email: trimmed, lowercase. Phone: ten NANP digits. Anything else is missing, and a key with a missing field has no value for that row.

A key value is `level (1 byte) || 0x1f || value || 0x1f || value ...`, so values of different keys never collide.

## Invitation

`ovl1.` + base64url(JSON `{ secret, terms, mailbox, expires }`), where `secret` is 32 random bytes (base64url). The token is a credential until used.

## Mailbox

A mailbox id is the first 16 bytes, in hex, of `HMAC-SHA256(secret, "overlap/1 mailbox")`. Messages are named `hello-i`, `hello-a`, and `<i|a>-<sid>-<n>`; each is at most 8 MiB. Since the secret rotates after each run, each run meets in a fresh mailbox.

## Session

1. Each side deletes its own old messages in the mailboxes of its current and previous secret, then writes `hello-<role>` = `"OVL1" || protocol u32 || minProtocol u32 || sid (8 random bytes) || X25519 public key` to its current mailbox.
2. It waits for the partner's hello in either mailbox. Finding it under the previous secret, it moves its own hello there (this heals a run cut after one side rotated).
3. `th = SHA256("overlap/1 handshake" || hello_i || hello_a)`; `okm = HKDF-SHA256(salt = th, ikm = X25519(dh) || psk, info = "overlap/1 keys", 128)`. `okm` splits into `k_i2a`, `k_a2i`, `k_confirm` and `next_secret`.
4. Each side writes `<role>-<sid>-0` = `partner_sid || HMAC(k_confirm, role_byte || th)` and checks the partner's. A mismatch ends the run before any data. If the partner's hello changes, the partner restarted, and the handshake starts again.
5. Data message `n` (from 1) is `last (1 byte) || XChaCha20-Poly1305(key_dir, nonce = 16 zero bytes || n u64, aad = "overlap/1 frame <dir>" || n u64 || last)`. A logical message is `len u32 || data`, zero-padded to the Padmé length of `len + 4` and split into 4 MiB chunks.

## Exchange (match mode)

1. **Terms.** Each side sends `{ terms (canonical), standardization, bucket }`. Any difference ends the run.
2. **Round 1.** Each side picks a fresh RFC 9497 OPRF key (ristretto255-SHA512) and a random permutation of its `R` row slots (padding included). For each slot and key it sends a 16-byte tag (`Evaluate(key, value)` truncated, or random for a missing value or padding row), followed by `Blind(value)` for every slot (random input where missing). Layout: `R * K` tags, then `R * K` blinded elements.
3. **Round 2.** Each side returns `BlindEvaluate(key, element)` for every partner element, then finalizes its own and looks the results up in the partner's tags. Every candidate is `(inviter slot, acceptor slot, key level)`, and only levels that agree count.
4. **Resolve.** Keys in order. At each key, a pair is accepted when neither row is already matched and each row has exactly one candidate at that key; rows with several candidates fall through to later keys. Both sides exchange `SHA256` of the sorted pair list and its length; any difference ends the run before payload.
5. **Payload.** Each side sends `[(own slot, [values in label order])]` for the pairs it resolved itself. A receiver refuses any slot outside its own pairs, a missing pair, or a wrong value count.
6. **Done.** Each side sends `{ done, count }`. On receiving the partner's, it stores `next_secret` as current and the used secret as previous, and deletes its own messages except the last.

## Exchange (count mode)

Each side hashes its distinct key values to ristretto255, multiplies them by a fresh scalar `a`, pads them to `R` with random points, shuffles them and sends them. It multiplies the partner's set by `a`, shuffles that and returns it. The count is the size of the intersection between its own doubly-blinded set (shuffled, as returned) and the partner's set, which it blinded itself. Both sides compare counts in `done`.
