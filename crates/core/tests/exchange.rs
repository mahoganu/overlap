use overlap_core::csv::{self, Table};
use overlap_core::error::Error;
use overlap_core::exchange::{self, Outcome, Plan};
use overlap_core::fields::{detect, Mapping};
use overlap_core::output::results_csv;
use overlap_core::session::{handshake, mem_pair, MemChannel, Role};

const A: &str = include_str!("../../../examples/agency_a.csv");
const B: &str = include_str!("../../../examples/agency_b.csv");

fn mapping(t: &Table, share: &[&str]) -> Mapping {
    Mapping { fields: detect(&t.header), share: share.iter().map(|s| t.column(s).unwrap()).collect() }
}

type Side = Result<(Table, Plan, Outcome), Error>;

fn side(ch: MemChannel, role: Role, text: &str, share: &[&str], yes: bool) -> Side {
    let t = csv::parse(text)?;
    let m = mapping(&t, share);
    let mut s = handshake(ch, role, "42-acid-acorn")?;
    let plan = exchange::agree(&mut s, &exchange::make_offer(&t, &m)?)?;
    exchange::consent(&mut s, yes)?;
    let out = exchange::run(&mut s, &plan, &t, &m, 2026, &|_| {})?;
    Ok((t, plan, out))
}

fn both(share_a: &'static [&'static str], share_b: &'static [&'static str], yes_b: bool) -> (Side, Side) {
    let (a, b) = mem_pair();
    let tb = std::thread::spawn(move || side(b, Role::Join, B, share_b, yes_b));
    (side(a, Role::Start, A, share_a, true), tb.join().unwrap())
}

#[test]
fn finds_shared_people_and_swaps_only_their_columns() {
    let (a, b) = both(&["case_manager"], &["enrolled"], true);
    let (ta, pa, oa) = a.unwrap();
    let (tb, pb, ob) = b.unwrap();
    assert_eq!(pa.keys.len(), 4, "ssn, last+first+dob, first+dob+zip, last+dob+zip");
    assert_eq!(pa.keys, pb.keys);
    assert_eq!(oa.matches.iter().map(|m| (m.row, m.level)).collect::<Vec<_>>(), vec![(0, 0), (1, 1), (2, 2), (4, 1)]);
    assert_eq!(ob.matches.iter().map(|m| m.row).collect::<Vec<_>>(), vec![0, 1, 2, 4]);
    let csv_a = results_csv(&ta, &pa, &oa);
    assert!(csv_a.starts_with("client_id,ssn,first,last,dob,zip,case_manager,Matched on,Partner: enrolled\r\n"), "{csv_a}");
    assert!(csv_a.contains("c2,123-45-6782,Bob,Ray,1985-07-21,20002,J. Chen,Last name + First name + Date of birth,2024-02-03"));
    assert!(!csv_a.contains("c4,"), "c4 is not shared");
    let csv_b = results_csv(&tb, &pb, &ob);
    assert!(csv_b.contains("'=HYPERLINK"), "a partner's formula arrives neutralized: {csv_b}");
    assert!(!csv_b.contains("p4,"));
}

#[test]
fn declining_stops_both_sides() {
    let (a, b) = both(&["case_manager"], &[], false);
    assert_eq!(a.err(), Some(Error::PartnerDeclined));
    assert_eq!(b.err(), Some(Error::Cancelled));
}

#[test]
fn no_common_identifiers_stops_before_matching() {
    let (a, b) = mem_pair();
    let only_email = "id,email\n1,a@example.org\n";
    let tb = std::thread::spawn(move || side(b, Role::Join, only_email, &[], true));
    let ra = side(a, Role::Start, A, &[], true);
    assert!(matches!(ra, Err(Error::Usage(ref m)) if m.contains("in common")), "{ra:?}");
    assert!(matches!(tb.join().unwrap(), Err(Error::Usage(_))));
}
