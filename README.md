# Overlap

Find the people you and another organization both serve, and share details about only those people. Nothing about anyone else leaves your computer.

## Using it

1. Download Overlap for your computer from the [latest release](../../releases/latest) and open it. Nothing to install, no account.
2. One of you clicks **Start an exchange**, picks their spreadsheet (Excel or CSV), and gets a code like `4127-acorn-wiry`.
3. Read the code to your partner over the phone. They click **Join an exchange**, type it, and pick their spreadsheet.
4. Each of you checks which columns hold names, dates of birth and so on (Overlap guesses), and ticks anything you're willing to share about the people you have in common.
5. Both screens show exactly what will happen. When you both click **Agree**, Overlap finds the shared people and you can save the results.

Both of you need to have the app open at the same time, like a phone call. A code works once.

**First launch.** Overlap isn't signed by Apple or Microsoft yet, so each warns the first time:
- **Mac:** unzip `Overlap-mac.zip` and drag **Overlap** to Applications. The first time you open it, macOS says it can't check it for malware. Click **Done**, open **System Settings → Privacy & Security**, scroll down, click **Open Anyway**, and confirm. After that it opens normally. It runs on Apple silicon and Intel Macs.
- **Windows:** if it says "Windows protected your PC", click **More info**, then **Run anyway**.

## What each side learns

- Which of your people are also on your partner's list, and which details matched (for example "Last name + First name + Date of birth").
- The columns your partner agreed to share, for those people only.
- Your partner's list size, rounded up (for example "at most 2,048 people").

Nothing else. Names, dates and numbers are never sent in readable form. They're turned into one-time scrambled tags that only match when both sides hold the same value, so neither side can look anyone up, and the relay in between sees only scrambled data. If someone else tries the code, or a message is altered on the way, the exchange stops before anything is shared.

People are matched on the first of these that both files have: Social Security number; last name + first name + date of birth; first name + date of birth + ZIP; last name + date of birth + ZIP; email; phone. Names are compared without accents, punctuation or suffixes, and dates in any common format. If a person's details match more than one person on the other list, they're left out rather than guessed.

## How it works

- **Code:** the room number lets the relay pair you. The two words are a password for SPAKE2 (a PAKE). Both apps derive the same key only if they used the same code, and an eavesdropper or the relay gets no chance to guess it offline.
- **Matching:** each side computes RFC 9497 OPRF tags (ristretto255) of its key values under its own fresh key, and obtains the partner's tags of its own values blindly. Each side works out the matches itself and compares a hash of the result. A side sends details only for people its own computation matched, so a dishonest app can't get data about people it doesn't already have.
- **Transport:** one WebSocket through the relay, XChaCha20-Poly1305 frames, Padmé padding.

[SPEC.md](SPEC.md) has the details. All cryptography comes from maintained libraries (RustCrypto, dalek, Meta's `voprf`); none is hand-written here.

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

The interface follows hyperborea's INDUSTRIAL design system, set in JetBrains Mono (OFL, `crates/app/assets/`). The word list is the [EFF short word list](https://www.eff.org/dice) (CC BY 3.0 US); see [NOTICE](NOTICE).
