//! Two apps meeting through a real relay on localhost, exactly as the window runs them.

use overlap::flow::{self, Event, Job, Side};
use overlap::{load, relay};
use overlap_core::fields::{detect, Mapping};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

fn start_relay() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || relay::serve_on(l));
    format!("ws://{addr}")
}

fn job(relay: &str, side: Side, file: &str, share: &[&str]) -> Job {
    let t = load::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(file)).unwrap();
    let m = Mapping { fields: detect(&t.header), share: share.iter().map(|s| t.column(s).unwrap()).collect() };
    flow::spawn(relay.to_string(), side, std::sync::Arc::new(t), m, || {})
}

/// Answer the agreement question with `agree`; return the final event.
fn drive(j: &Job, agree: bool, on_code: impl FnOnce(String)) -> Event {
    let mut on_code = Some(on_code);
    loop {
        match j.events.recv_timeout(Duration::from_secs(120)).expect("event") {
            Event::Code(c) => (on_code.take().unwrap())(c),
            Event::Review(_) => j.decide(agree),
            Event::Status(_) => {}
            e => return e,
        }
    }
}

#[test]
fn two_apps_find_shared_people_through_the_relay() {
    exchange_via(start_relay());
}

/// `OVERLAP_TEST_RELAY=ws://host:port cargo test -p overlap --test relay -- --ignored`
#[test]
#[ignore = "needs a running relay named in OVERLAP_TEST_RELAY"]
fn two_apps_through_an_external_relay() {
    exchange_via(std::env::var("OVERLAP_TEST_RELAY").expect("set OVERLAP_TEST_RELAY"));
}

fn exchange_via(relay: String) {
    let a = job(&relay, Side::Start, "clinic.csv", &["Case Manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let code: String = code_rx.recv().unwrap();
        // People type codes loosely.
        let typed = code.replace('-', " ").to_uppercase();
        let b = job(&relay2, Side::Join(typed), "shelter.csv", &["bed"]);
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let eb = tb.join().unwrap();
    let Event::Done { matched: ma, csv: ca, .. } = ea else { panic!("start side failed") };
    let Event::Done { matched: mb, csv: cb, .. } = eb else { panic!("join side failed") };
    assert_eq!((ma, mb), (100, 100));
    assert!(ca.contains("Partner: bed"));
    assert!(cb.contains("Partner: Case Manager"));
}

#[test]
fn a_wrong_code_stops_both_and_the_room_is_gone() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &[]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let code: String = code_rx.recv().unwrap();
        let room = code.split('-').next().unwrap().to_string();
        let wrong = if code.ends_with("-acid") { format!("{room}-acid-acorn") } else { format!("{room}-acid-acid") };
        let b = job(&relay2, Side::Join(wrong.clone()), "shelter.csv", &[]);
        let first = drive(&b, true, |_| {});
        // The same room cannot be tried again.
        let again = job(&relay2, Side::Join(wrong), "shelter.csv", &[]);
        (first, drive(&again, true, |_| {}))
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let (eb, retry) = tb.join().unwrap();
    for e in [ea, eb] {
        let Event::Failed(m) = e else { panic!("should fail") };
        assert!(m.contains("didn't match"), "{m}");
    }
    let Event::Failed(m) = retry else { panic!("retry should fail") };
    assert!(m.contains("isn't active"), "{m}");
}

#[test]
fn declining_tells_the_partner() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &["Case Manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let b = job(&relay2, Side::Join(code_rx.recv().unwrap()), "shelter.csv", &[]);
        drive(&b, false, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    tb.join().unwrap();
    let Event::Failed(m) = ea else { panic!("should fail") };
    assert!(m.contains("chose not to go ahead"), "{m}");
}

#[test]
fn cancel_interrupts_a_wait() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &[]);
    loop {
        if let Event::Code(_) = a.events.recv_timeout(Duration::from_secs(20)).expect("code") {
            break;
        }
    }
    let t = std::time::Instant::now();
    a.cancel();
    loop {
        match a.events.recv_timeout(Duration::from_secs(10)).expect("cancel took too long") {
            Event::Failed(m) => {
                assert!(m.contains("Cancelled"), "{m}");
                break;
            }
            Event::Status(_) => {}
            _ => panic!("unexpected event"),
        }
    }
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn an_excel_file_matches_like_its_csv() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &["Case Manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let b = job(&relay2, Side::Join(code_rx.recv().unwrap()), "shelter.xlsx", &["bed"]);
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let Event::Done { matched, csv, .. } = ea else { panic!("start side failed") };
    let Event::Done { matched: mb, .. } = tb.join().unwrap() else { panic!("join side failed") };
    assert_eq!((matched, mb), (100, 100), "Excel dates, numeric SSNs and ZIPs that lost their zeros still match");
    assert_eq!(csv.matches("Social Security number").count(), 70);
}

#[test]
/// The 100 shared people are recorded as two organizations would: 60 with the same details
/// formatted differently and 10 under a nickname (both match on SSN), 15 with no SSN at the
/// shelter and 5 with a mistyped SSN and different ZIP (name and birth date), 10 with a changed
/// last name and no SSN (first name, birth date and ZIP). The clinic lists Jordan Ellison twice,
/// so that match is ambiguous and left out. One shared person's bed looks like a formula.
fn the_clinic_and_shelter_examples_match_as_designed() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &["Case Manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let b = job(&relay2, Side::Join(code_rx.recv().unwrap()), "shelter.csv", &["bed"]);
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let Event::Done { matched, ambiguous, csv } = ea else { panic!("clinic side failed") };
    let Event::Done { matched: mb, csv: cb, .. } = tb.join().unwrap() else { panic!("shelter side failed") };
    assert_eq!((matched, mb), (100, 100), "every shared person, by the path the generator designed");
    assert!(ambiguous > 0, "the duplicated clinic record is left out");
    assert!(!csv.contains("Ellison") && !cb.contains("Ellison"));
    for (key, n) in [("Social Security number", 70), ("Last name + First name + Date of birth", 20), ("First name + Date of birth + ZIP code", 10)] {
        assert_eq!(csv.matches(key).count(), n, "{key}");
    }
    assert!(csv.contains("'=HYPERLINK"), "the formula-looking bed value arrives neutralized");
}

/// Large lists make the matching messages far bigger than network buffers. Both sides must not
/// block writing to each other at the same time, or the exchange deadlocks.
#[test]
fn large_lists_do_not_deadlock() {
    use overlap_core::csv::Table;
    fn table(range: std::ops::Range<u32>) -> Table {
        let header = vec!["id".into(), "ssn".into(), "note".into()];
        // Unique SSNs: (group, serial) encodes i in base 89.
        let rows = range.map(|i| vec![format!("r{i}"), format!("234-{:02}-{:04}", 10 + i % 89, 1000 + i / 89), format!("n{i}")]).collect();
        Table { header, rows }
    }
    let relay = start_relay();
    let spawn = |side: Side, t: Table| {
        let m = Mapping { fields: detect(&t.header), share: vec![2] };
        flow::spawn(relay.clone(), side, std::sync::Arc::new(t), m, || {})
    };
    let n: u32 = std::env::var("OVERLAP_TEST_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(30_000);
    let a = spawn(Side::Start, table(0..n));
    let (code_tx, code_rx) = std::sync::mpsc::channel::<String>();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let n: u32 = std::env::var("OVERLAP_TEST_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(30_000);
        let t = table(n / 3 * 2..n / 3 * 2 + n);
        let m = Mapping { fields: detect(&t.header), share: vec![2] };
        let b = flow::spawn(relay2, Side::Join(code_rx.recv().unwrap()), std::sync::Arc::new(t), m, || {});
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let Event::Done { matched, .. } = ea else { panic!("start side failed") };
    let Event::Done { matched: mb, .. } = tb.join().unwrap() else { panic!("join side failed") };
    let n: usize = std::env::var("OVERLAP_TEST_ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(30_000);
    assert_eq!((matched, mb), (n - n / 3 * 2, n - n / 3 * 2));
}

#[test]
fn guessing_codes_is_rate_limited() {
    let relay = start_relay();
    let mut refused = None;
    for i in 0..40 {
        let b = job(&relay, Side::Join(format!("{}-acid-acorn", 10_000 + i)), "shelter.csv", &[]);
        let Event::Failed(m) = drive(&b, true, |_| {}) else { panic!("an unknown room can't succeed") };
        if m.contains("Too many codes") {
            refused = Some(i);
            break;
        }
        assert!(m.contains("isn't active"), "{m}");
    }
    assert_eq!(refused, Some(30), "the 31st attempt in a minute is refused");
}

#[test]
fn codes_have_five_digit_rooms() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "clinic.csv", &[]);
    let code = loop {
        if let Event::Code(c) = a.events.recv_timeout(Duration::from_secs(20)).expect("code") {
            break c;
        }
    };
    a.cancel();
    let room = code.split('-').next().unwrap();
    assert_eq!(room.len(), 5, "{code}");
}

#[test]
fn cancel_works_while_connecting() {
    // A server that accepts the connection and then never answers.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = format!("ws://{}", silent.local_addr().unwrap());
    std::thread::spawn(move || {
        let _held: Vec<_> = silent.incoming().take(1).collect();
        std::thread::sleep(Duration::from_secs(60));
    });
    let a = job(&relay, Side::Start, "clinic.csv", &[]);
    std::thread::sleep(Duration::from_millis(500));
    let t = std::time::Instant::now();
    a.cancel();
    loop {
        match a.events.recv_timeout(Duration::from_secs(10)).expect("cancel took too long") {
            Event::Failed(m) => {
                assert!(m.contains("Cancelled"), "{m}");
                break;
            }
            Event::Status(_) => {}
            _ => panic!("unexpected event"),
        }
    }
    assert!(t.elapsed() < Duration::from_secs(3));
}
