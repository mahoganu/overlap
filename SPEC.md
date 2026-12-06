# Overlap protocol, version 1

Two apps, **start** (gets the code) and **join** (types it), each hold a table of people. They learn which rows they share and swap the columns each agreed to share, for shared rows only. This is the reference for `crates/core`.

## Threat model

- Each side may run modified software. A modified partner must not obtain shared columns for anyone whose identifying values it does not already hold, and must not learn anything about rows the two sides don't share beyond the rounded row count.
- The relay sees ciphertext, sizes (padded) and timing, and may drop, alter or replay messages. Altering or replaying ends the exchange. The relay cannot guess the code offline.
- Out of scope: a partner putting specific people in its own list to test whether you have them (inherent to set intersection, limited by the fixed keys), and compromised computers.

## Code and relay

A code is `<room>-<word>-<word>`. The relay assigns the 4-digit room, and the words come from the EFF short list (1,296 words, about 20.7 bits). Start opens `wss://relay/new` and gets `{"room": n}`. Join opens `/join/n`; the relay pairs them once and sends `{"paired": true}` to both, then forwards binary messages. A room is gone when either side leaves, so each code gets one attempt.

## Session

1. SPAKE2 (Ed25519 group, RustCrypto `spake2`): start is A, join is B, the identities are `overlap/1 start` and `overlap/1 join`, and the password is the canonical code. Each side sends its message.
2. `th = SHA256("overlap/1 transcript" || msgA || msgB)`. `HKDF-SHA256(salt = th, ikm = spake_key, info = "overlap/1 keys")` gives 96 bytes: the start-to-join key, the join-to-start key, and the confirmation key.
3. Each side sends `HMAC(confirm_key, role || th)` and checks the other's. A mismatch means a wrong code.
4. Message n (counting from 1 in each direction) is `last (1 byte) || XChaCha20-Poly1305(key, nonce = 16 zero bytes || n, aad = "overlap/1 frame <role>" || n || last)`. A logical message is `len u32 || data`, zero-padded to the Padmé length of `len + 4` and split into 4 MiB chunks.

## Offer and consent

Each side sends `{protocol, standardization, fields, share, bucket}`:
- `fields`: the identity fields it has;
- `share`: the column names it offers;
- `bucket`: its row count rounded up to a power of two, at least 1,024.

The keys are those from the fixed list (ssn; last+first+dob; first+dob+zip; last+dob+zip; email; phone) whose fields both sides have, in that order. No keys in common ends the exchange. Each person sees the plan, and each side sends `{agree}`. Both must agree.

## Matching

1. **Key values.** `level || 0x1f || value || ...`, after standardization version 1:
   - names: accents and punctuation removed, suffixes dropped, letters only;
   - dates: YYYY-MM-DD;
   - SSN: 9 digits, invalid and placeholder values dropped, leading zeros restored;
   - ZIP: 5 digits, leading zeros restored;
   - email: lowercase;
   - phone: 10 NANP digits.
2. **Round 1.** Each side draws a fresh OPRF key (RFC 9497, ristretto255-SHA512) and a random permutation of its `bucket` slots. It sends a 16-byte tag per slot and key (`Evaluate` truncated, or random for a missing value or padding), then a blinded element per slot and key.
3. **Round 2.** Each side returns `BlindEvaluate` of every partner element, then finalizes its own. Wherever a finalized value equals a partner tag at the same key level, the pair is a candidate.
4. **Resolve.** Keys in order. A pair is accepted when neither row is taken and each row has exactly one candidate at that key; other rows fall through to later keys. Both sides send `SHA256` of the sorted pair list and its length, and any difference ends the exchange before anything is shared.
5. **Shared columns.** Each side sends `[(own slot, values)]` for the pairs it resolved itself. A receiver refuses rows outside its own pairs.
