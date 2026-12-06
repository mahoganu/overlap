# Overlap

Find the people you and another organization both serve, and share details about only those people. Nothing about anyone else leaves your computer.

## Using it

1. Download Overlap for your computer from the [latest release](../../releases/latest) and open it. Nothing to install, no account.
2. One of you clicks **Start an exchange**, picks their spreadsheet (Excel or CSV), and gets a code like `41273-acorn-wiry`.
3. Read the code to your partner over the phone. They click **Join an exchange**, type it, and pick their spreadsheet.
4. Each of you checks which columns hold names, dates of birth and so on (Overlap guesses), and ticks anything you're willing to share about the people you have in common.
5. Both screens show exactly what will happen. When you both click **Agree**, Overlap finds the shared people and you can save the results.

Both of you need to have the app open at the same time, like a phone call. A code works once.

**First launch.** Overlap isn't signed by Apple or Microsoft yet, so each warns the first time:
- **Mac:** unzip `Overlap-mac.zip` and drag **Overlap** to Applications. The first time you open it, macOS says it can't check it for malware. Click **Done**, open **System Settings → Privacy & Security**, scroll down, click **Open Anyway**, and confirm. After that it opens normally. It runs on Apple silicon and Intel Macs.
- **Windows:** if it says "Windows protected your PC", click **More info**, then **Run anyway**.

## How it works

Each person's spreadsheet has two kinds of columns. **Match** columns (name, date of birth, SSN, ZIP, email, phone) are only used to find the people both lists have, and are never sent in readable form. **Share** columns are whatever else each person ticks; they are sent in full, but only for the people on both lists. For example, a clinic sharing `Case Manager` and a shelter sharing `bed` each end up with their own matched rows plus the other's column.

## What each side learns

- Which of your people are also on your partner's list, and which details matched (for example "Last name + First name + Date of birth").
- The columns your partner agreed to share, for those people only.
- Your partner's list size, rounded up (for example "at most 2,048 people").

Nothing else. Names, dates and numbers are never sent in readable form. They're turned into one-time scrambled tags that only match when both sides hold the same value, so neither side can look anyone up, and the relay in between sees only scrambled data. If someone else tries the code, or a message is altered on the way, the exchange stops before anything is shared.

## Technical details

All cryptography comes from maintained libraries: RustCrypto (`spake2`, `sha2`, `hkdf`, `hmac`, `chacha20poly1305`) and Meta's `voprf` (RFC 9497). None is written here. [SPEC.md](SPEC.md) is the byte-level reference.

**1. Pairing.** Start opens `wss://relay/new`, and the relay assigns a free 5-digit room. The app adds two random words from the 1,296-word EFF short list, giving a code like `41273-acorn-wiry`. Join opens `/join/41273`. The relay pairs the two connections once and then only forwards binary messages: it stores nothing, logs no addresses, and closes the room when either side leaves, so each code gets one attempt. It also holds at most 8 messages per direction (a slow reader pauses the sender), drops a connection that stops reading, and limits each address to 20 open rooms and 30 code attempts a minute.

**2. Session keys.** Both apps run SPAKE2 (Ed25519 group) with the whole code as the password; Start is A and Join is B. They only derive the same key if they typed the same code. An eavesdropper, or the relay itself, gets no offline guesses at the roughly 20.7 bits in the two words, and an active attacker gets one online guess, after which the room is gone. The key and a hash of both SPAKE2 messages go through HKDF-SHA256 to give one key per direction and a confirmation key. Each side sends an HMAC over its role and the transcript and checks the other's before anything else is sent. Every later message is XChaCha20-Poly1305 with a counter nonce and the direction and position bound in, so a dropped, reordered, replayed or altered message ends the exchange. Payloads are padded with Padmé, and large ones split into 4 MiB frames.

**3. Offers and consent.** Each side sends which match fields it has, the names of its share columns, and its row count rounded up to a power of two (at least 1,024; at most 2,097,152 rows per file). Both derive the same matching keys: the entries of this fixed list whose fields both sides have, in this order:
- SSN
- last name + first name + date of birth
- first name + date of birth + ZIP
- last name + date of birth + ZIP
- first name + email
- first name + phone

(Email and phone are paired with a first name because households often share them.)

Each person sees exactly what will be shared and must agree.

**4. Standardization.** Values are cleaned identically on both sides before matching:
- **names:** accents, punctuation, spaces and suffixes such as JR and III removed, uppercase;
- **dates:** YYYY-MM-DD, M/D/YYYY or D/M/YYYY (whichever the column's values show), YYYYMMDD, month names and 2-digit years become YYYY-MM-DD; impossible or placeholder dates are dropped;
- **SSNs:** 9 digits, invalid ranges and placeholders dropped, leading zeros that spreadsheets strip restored;
- **ZIP codes:** first 5 digits, leading zeros restored;
- **email:** lowercase;
- **phone:** 10 digits.

Each key value is `level ‖ value ‖ value…`, so values from different keys never collide.

**5. Matching (OPRF, both directions).** Each side draws a fresh OPRF key (ristretto255-SHA512) and shuffles its rows into its padded slots. For every slot and key it sends a 16-byte tag: the OPRF of the value under its own key, or random bytes for a missing value or a padding row. With each tag it sends the value blinded. Each side evaluates the other's blinded values with its own key and sends them back, and each unblinds its own. Now each side holds the other's tag for each of its own values, so it can see which of its rows match which of the other's slots, and at which key. Values are only ever seen as tags or blinded points, so neither side can test a value it doesn't already hold, and the relay sees nothing but padded ciphertext. The sides take turns (Start sends, Join answers and sends, Start answers), so neither is ever sending a large message while the other is too, which would stall the relay.

**6. Resolving.** Keys are tried in order. A pair is accepted only if neither row is already matched and each row has exactly one candidate at that key; anything ambiguous falls through to later keys or is left out rather than guessed. Both sides hash their sorted pair lists and compare, and any difference stops the exchange before anything is shared.

**7. Sharing.** Each side sends its share columns for the rows *its own computation* matched, and the receiver refuses data for any row outside its own matches. A tampered app therefore can't make the other side send data about people it doesn't already have. The results file is your own matched rows plus `Matched on` and the partner's share columns; any cell that would run as a spreadsheet formula is neutralized.

**What each side learns:** which of its own rows matched and on which key, the partner's share columns for those rows, and the partner's rounded row count. **What it doesn't stop:** a dishonest partner can fill its list with guesses (up to its list size) to test whether you have specific people. That is inherent to private set intersection. The fixed list of strong keys stops it from trying whole ranges, and the app shows both list sizes and warns when the partner's is far larger than yours. Only exchange with organizations you'd trust with the result anyway.

## Running a relay

The relay pairs two apps and forwards scrambled messages. It stores nothing and logs no addresses. Any always-on computer can run it for free:

```sh
overlap relay 127.0.0.1:8787
```

To make it reachable as `wss://`, put it behind a free [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/) (`cloudflared tunnel --url http://127.0.0.1:8787`, or a named tunnel for a stable address), or any HTTPS reverse proxy. Release builds have the address compiled in from the `OVERLAP_RELAY` repository variable. People can change it under **Connection settings**, and both sides must use the same one.

## Trying it

One side opens `examples/clinic.csv` and shares `Case Manager`, the other opens `examples/shelter.csv` and shares `bed`. Expect 100 people on both lists: 70 matched on SSN, 20 on name and birth date, 10 on first name, birth date and ZIP.

## Building

```sh
cargo test --workspace
OVERLAP_RELAY=wss://relay.example.org cargo build --release   # target/release/overlap
```

| path | contents |
|---|---|
| `crates/core` | standardization, the code, the encrypted session, matching |
| `crates/app` | the window, spreadsheet loading, the relay and its client |
| `examples/` | two made-up lists with 100 people in common: `clinic.csv`, and `shelter.csv` (also as `shelter.xlsx`) |

Third-party licences are in [NOTICE](NOTICE).
