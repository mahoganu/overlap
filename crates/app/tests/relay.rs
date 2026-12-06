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
    flow::spawn(relay.to_string(), side, t, m, || {})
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
    let a = job(&relay, Side::Start, "agency_a.csv", &["case_manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let code: String = code_rx.recv().unwrap();
        // People type codes loosely.
        let typed = code.replace('-', " ").to_uppercase();
        let b = job(&relay2, Side::Join(typed), "agency_b.csv", &["enrolled"]);
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let eb = tb.join().unwrap();
    let Event::Done { matched: ma, csv: ca, .. } = ea else { panic!("start side failed") };
    let Event::Done { matched: mb, csv: cb, .. } = eb else { panic!("join side failed") };
    assert_eq!((ma, mb), (4, 4));
    assert!(ca.contains("Partner: enrolled") && ca.contains("2024-05-06"));
    assert!(cb.contains("Partner: case_manager") && cb.contains("J. Chen"));
}

#[test]
fn a_wrong_code_stops_both_and_the_room_is_gone() {
    let relay = start_relay();
    let a = job(&relay, Side::Start, "agency_a.csv", &[]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let code: String = code_rx.recv().unwrap();
        let room = code.split('-').next().unwrap().to_string();
        let wrong = if code.ends_with("-acid") { format!("{room}-acid-acorn") } else { format!("{room}-acid-acid") };
        let b = job(&relay2, Side::Join(wrong.clone()), "agency_b.csv", &[]);
        let first = drive(&b, true, |_| {});
        // The same room cannot be tried again.
        let again = job(&relay2, Side::Join(wrong), "agency_b.csv", &[]);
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
    let a = job(&relay, Side::Start, "agency_a.csv", &["case_manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let b = job(&relay2, Side::Join(code_rx.recv().unwrap()), "agency_b.csv", &[]);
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
    let a = job(&relay, Side::Start, "agency_a.csv", &[]);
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
    let a = job(&relay, Side::Start, "agency_a.csv", &["case_manager"]);
    let (code_tx, code_rx) = std::sync::mpsc::channel();
    let relay2 = relay.clone();
    let tb = std::thread::spawn(move || {
        let b = job(&relay2, Side::Join(code_rx.recv().unwrap()), "agency_b.xlsx", &["enrolled"]);
        drive(&b, true, |_| {})
    });
    let ea = drive(&a, true, |c| code_tx.send(c).unwrap());
    let Event::Done { matched, csv, .. } = ea else { panic!("start side failed") };
    let Event::Done { matched: mb, .. } = tb.join().unwrap() else { panic!("join side failed") };
    assert_eq!((matched, mb), (4, 4), "dates as Excel dates and SSNs as numbers still match");
    assert!(csv.contains("c1,123-45-6781,Ann,Lee,1990-03-04,20001,M. Ortiz,Social Security number,2024-01-02"), "{csv}");
}

#[test]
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
