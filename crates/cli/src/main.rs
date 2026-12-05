//! overlap: find the records two organizations share without revealing the rest.

mod backends;
mod config;
mod server;

use backends::{now_secs, NativeBackend, NativeEnv};
use config::{Exchange, KeyFile};
use overlap_core::csv;
use overlap_core::exchange::{self, Party, RunOptions};
use overlap_core::invite::Invitation;
use overlap_core::keys::{self, Columns};
use overlap_core::ops::ThreadPool;
use overlap_core::output;
use overlap_core::terms::{key_name, key_strength, Mode, Role, Terms};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
overlap: find the records two organizations share, and swap agreed columns for those records only.

USAGE
  overlap init     [INPUT.csv] [--out exchange.json]
  overlap invite   exchange.json [--hours 72] [--token-out invitation.txt]
  overlap accept   INVITATION|@file [INPUT.csv] [--out exchange.json] [--mailbox LOCATION] [--yes]
  overlap check    exchange.json INPUT.csv
  overlap run      exchange.json INPUT.csv OUTDIR [--raw] [--wait-minutes 60] [--force]
  overlap mailbox-server [--listen 127.0.0.1:8787] [--data DIR] [--max-gb 4] [--ttl-hours 48]

A typical first exchange
  1. The inviter runs `overlap init clients.csv`, edits exchange.json (purpose, keys, columns
     to send, mailbox), then `overlap invite exchange.json` and sends the printed invitation to
     the partner over a channel they trust.
  2. The partner runs `overlap accept @invitation.txt their.csv`, reviews the terms, and maps
     their columns in the exchange.json it writes.
  3. Both run `overlap run exchange.json INPUT.csv results/` around the same time (each waits
     for the other). Later runs repeat step 3, for example from cron.

MAILBOX
  https://host        an overlap mailbox server (`overlap mailbox-server`)
  /path/or/C:\\path    a folder both parties can reach (shared drive, synced or mounted share)
  sftp://user@host/p  an SFTP server; uses OpenSSH, key authentication, known_hosts
";

fn main() -> ExitCode {
    disable_core_dumps();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("init") => cmd_init(&args[1..]),
        Some("invite") => cmd_invite(&args[1..]),
        Some("accept") => cmd_accept(&args[1..]),
        Some("check") => cmd_check(&args[1..]),
        Some("run") => cmd_run(&args[1..]),
        Some("mailbox-server") => cmd_server(&args[1..]),
        Some("--version" | "-V") => {
            println!("overlap {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            print!("{USAGE}");
            return if args.is_empty() || args[0] == "--help" || args[0] == "-h" { ExitCode::SUCCESS } else { ExitCode::from(64) };
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("overlap: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Crash dumps would hold every input row and the secret.
fn disable_core_dumps() {
    #[cfg(unix)]
    unsafe {
        let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        libc::setrlimit(libc::RLIMIT_CORE, &zero);
    }
}

struct Args {
    positional: Vec<String>,
    flags: BTreeMap<String, String>,
}

/// `--name value` and `--name=value` options, `--switch` flags, the rest positional.
fn parse_args(raw: &[String], switches: &[&str], options: &[&str]) -> Result<Args, String> {
    let mut a = Args { positional: vec![], flags: BTreeMap::new() };
    let mut it = raw.iter();
    while let Some(x) = it.next() {
        if let Some(name) = x.strip_prefix("--") {
            let (name, inline) = match name.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (name, None),
            };
            if switches.contains(&name) {
                a.flags.insert(name.into(), String::new());
            } else if options.contains(&name) {
                let v = match inline {
                    Some(v) => v,
                    None => it.next().ok_or(format!("--{name} needs a value"))?.clone(),
                };
                a.flags.insert(name.into(), v);
            } else {
                return Err(format!("unknown option --{name}"));
            }
        } else {
            a.positional.push(x.clone());
        }
    }
    Ok(a)
}

fn read_table(path: &str) -> Result<csv::Table, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{path} is not UTF-8 text; save it as CSV UTF-8"))?;
    csv::parse(&text).map_err(|e| format!("{path}: {e}"))
}

fn current_year() -> i32 {
    // Days since 1970 to a civil year (Howard Hinnant's algorithm).
    let z = (now_secs() / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2)) as i32
}

fn describe_terms(t: &Terms, role: Role) -> String {
    let mut s = String::new();
    s += &format!("  purpose:  {}\n", if t.purpose.is_empty() { "(none given)" } else { &t.purpose });
    s += &format!("  mode:     {}\n", match t.mode { Mode::Match => "match records", Mode::Count => "count shared records only" });
    for (i, k) in t.keys.iter().enumerate() {
        let st = key_strength(k);
        s += &format!("  key {}:    {}{}\n", i + 1, key_name(k), if st.weak { "  (WEAK: allowed by these terms)" } else { "" });
    }
    let list = |v: &[String]| if v.is_empty() { "nothing".to_string() } else { v.join(", ") };
    s += &format!("  you send: {}\n", list(t.send.by(role)));
    s += &format!("  you get:  {}\n", list(t.send.by(role.other())));
    s += &format!("  minimum gap between runs: {} hours\n", t.min_interval_hours);
    s
}

fn cmd_init(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &[], &["out"])?;
    let out = PathBuf::from(a.flags.get("out").cloned().unwrap_or("exchange.json".into()));
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    let mut columns = Columns::default();
    if let Some(input) = a.positional.first() {
        let t = read_table(input)?;
        columns.fields = keys::guess(&t.header);
    }
    let ex = Exchange { role: Role::Inviter, terms: Terms::default_match(), mailbox: String::new(), columns, key_file: "exchange.key".into() };
    ex.save(&out)?;
    println!("Wrote {}. Edit the purpose, keys, columns to send and the mailbox, then run `overlap invite {}`.", out.display(), out.display());
    Ok(())
}

fn cmd_invite(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &[], &["hours", "token-out"])?;
    let path = PathBuf::from(a.positional.first().ok_or("which exchange file?")?);
    let ex = Exchange::load(&path)?;
    if ex.role != Role::Inviter {
        return Err("this exchange file belongs to the acceptor".into());
    }
    NativeBackend::parse(&ex.mailbox)?;
    let hours: u64 = a.flags.get("hours").map_or(Ok(72), |h| h.parse()).map_err(|_| "--hours must be a whole number")?;
    let key_path = ex.key_path(&path);
    if key_path.exists() {
        return Err(format!("{} already exists; this exchange has a secret already", key_path.display()));
    }
    let inv = Invitation::new(ex.terms.clone(), ex.mailbox.clone(), now_secs(), hours.clamp(1, 24 * 30)).map_err(|e| e.to_string())?;
    KeyFile::new(inv.secret_bytes().map_err(|e| e.to_string())?).save(&key_path)?;
    let token = inv.encode();
    if let Some(out) = a.flags.get("token-out") {
        config::write_atomic(Path::new(out), (token.clone() + "\n").as_bytes(), true)?;
        println!("Wrote the invitation to {out}.");
    } else {
        println!("{token}");
    }
    eprintln!(
        "Send the invitation to your partner over a channel you trust; whoever holds it can take \
         their place until it is used. It expires in {hours} hours. The secret is in {}.",
        key_path.display()
    );
    Ok(())
}

fn cmd_accept(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &["yes"], &["out", "mailbox"])?;
    let src = a.positional.first().ok_or("which invitation? Pass the text or @file")?;
    let token = match src.strip_prefix('@') {
        Some(p) => fs::read_to_string(p).map_err(|e| format!("cannot read {p}: {e}"))?,
        None => src.clone(),
    };
    let inv = Invitation::decode(&token, now_secs()).map_err(|e| e.to_string())?;
    let out = PathBuf::from(a.flags.get("out").cloned().unwrap_or("exchange.json".into()));
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    println!("This invitation asks you to:\n{}", describe_terms(&inv.terms, Role::Acceptor));
    if !a.flags.contains_key("yes") {
        if !std::io::stdin().is_terminal() {
            return Err("pass --yes to accept without a prompt".into());
        }
        print!("Accept these terms? Type yes: ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).ok();
        if line.trim() != "yes" {
            return Err("not accepted; nothing was written".into());
        }
    }
    let mut columns = Columns::default();
    if let Some(input) = a.positional.get(1) {
        columns.fields = keys::guess(&read_table(input)?.header);
    }
    for label in &inv.terms.send.acceptor {
        columns.send.insert(label.clone(), String::new());
    }
    let ex = Exchange {
        role: Role::Acceptor,
        terms: inv.terms.clone(),
        mailbox: a.flags.get("mailbox").cloned().unwrap_or(inv.mailbox.clone()),
        columns,
        key_file: "exchange.key".into(),
    };
    let key_path = ex.key_path(&out);
    if key_path.exists() {
        return Err(format!("{} already exists", key_path.display()));
    }
    KeyFile::new(inv.secret_bytes().map_err(|e| e.to_string())?).save(&key_path)?;
    ex.save(&out)?;
    println!("Wrote {} and {}. Check the column mapping, then run `overlap check {} INPUT.csv`.", out.display(), key_path.display(), out.display());
    Ok(())
}

fn cmd_check(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &[], &[])?;
    let [path, input] = a.positional.as_slice() else { return Err("usage: overlap check exchange.json INPUT.csv".into()) };
    let ex = Exchange::load(Path::new(path))?;
    let table = read_table(input)?;
    ex.columns.check(&ex.terms, &table, ex.role).map_err(|e| e.to_string())?;
    let k = keys::build(&ex.terms, &table, &ex.columns, current_year());
    println!("{} rows. Terms:\n{}", table.rows.len(), describe_terms(&ex.terms, ex.role));
    for (i, key) in ex.terms.keys.iter().enumerate() {
        println!("  key {} ({}): {} rows usable, {} missing a field", i + 1, key_name(key), table.rows.len() - k.missing[i], k.missing[i]);
    }
    NativeBackend::parse(&ex.mailbox)?;
    println!("Ready.");
    Ok(())
}

fn cmd_run(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &["raw", "force", "quiet"], &["wait-minutes"])?;
    let [path, input, outdir] = a.positional.as_slice() else {
        return Err("usage: overlap run exchange.json INPUT.csv OUTDIR".into());
    };
    let path = Path::new(path);
    let ex = Exchange::load(path)?;
    let key_path = ex.key_path(path);

    let lock_path = key_path.with_extension("key.lock");
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)
        .map_err(|e| format!("cannot open {}: {e}", lock_path.display()))?;
    if lock.try_lock().is_err() {
        return Err("another run of this exchange is in progress".into());
    }

    let key = KeyFile::load(&key_path)?;
    if let (Some(last), false) = (key.last_run_at, a.flags.contains_key("force")) {
        let next = last + u64::from(ex.terms.min_interval_hours) * 3600;
        if now_secs() < next {
            return Err(format!(
                "the terms allow a run every {} hours; the last finished {} minutes ago (--force overrides)",
                ex.terms.min_interval_hours,
                (now_secs() - last) / 60
            ));
        }
    }
    let table = read_table(input)?;
    let backend = NativeBackend::parse(&ex.mailbox)?;
    fs::create_dir_all(outdir).map_err(|e| format!("cannot create {outdir}: {e}"))?;
    let wait: u64 = a.flags.get("wait-minutes").map_or(Ok(60), |m| m.parse()).map_err(|_| "--wait-minutes must be a whole number")?;

    let secrets = key.secrets()?;
    let party = Party { role: ex.role, terms: &ex.terms, table: &table, columns: &ex.columns, max_year: current_year() };
    let env = NativeEnv { quiet: a.flags.contains_key("quiet") };
    let opts = RunOptions { timeout_ms: wait * 60_000, idle_ms: 30 * 60_000 };
    let outcome = pollster::block_on(exchange::run(&party, &secrets, &backend, &env, &ThreadPool::new(), &opts))
        .map_err(|e| e.to_string())?;

    // The partner confirmed the run: rotate first, so a crash below cannot strand the secret.
    let used = if outcome.used_previous { secrets.previous.expect("previous") } else { secrets.current };
    key.rotated(outcome.next_secret, used, now_secs()).save(&key_path)?;

    let stamp = now_secs();
    let out = Path::new(outdir);
    let record = output::record_json(&ex.terms, ex.role, &outcome, stamp);
    config::write_atomic(&out.join(format!("record-{stamp}.json")), record.as_bytes(), true)?;
    match outcome.count {
        Some(c) => println!("Shared records: {c}"),
        None => {
            let csv_text = output::result_csv(&ex.terms, ex.role, &table, &ex.columns, &outcome, !a.flags.contains_key("raw"));
            let file = out.join(format!("matches-{stamp}.csv"));
            config::write_atomic(&file, csv_text.as_bytes(), true)?;
            println!("{} matches written to {}", outcome.matches.len(), file.display());
        }
    }
    if outcome.stats.ambiguous > 0 {
        println!("{} rows were left unmatched because a key value matched more than one record.", outcome.stats.ambiguous);
    }
    drop(lock);
    Ok(())
}

fn cmd_server(raw: &[String]) -> Result<(), String> {
    let a = parse_args(raw, &[], &["listen", "data", "max-gb", "ttl-hours"])?;
    let num = |k: &str, d: u64| a.flags.get(k).map_or(Ok(d), |v| v.parse::<u64>()).map_err(|_| format!("--{k} must be a whole number"));
    server::serve(server::ServerOptions {
        listen: a.flags.get("listen").cloned().unwrap_or("127.0.0.1:8787".into()),
        data: PathBuf::from(a.flags.get("data").cloned().unwrap_or("mailbox-data".into())),
        max_total_bytes: num("max-gb", 4)? << 30,
        ttl: Duration::from_secs(num("ttl-hours", 48)? * 3600),
        max_threads: 256,
    })
}
