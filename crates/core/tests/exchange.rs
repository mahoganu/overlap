//! Two parties, one thread, an in-memory mailbox and a virtual clock.

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;

use overlap_core::csv;
use overlap_core::error::Error;
use overlap_core::exchange::{run, Outcome, Party, RunOptions};
use overlap_core::keys::{guess, Columns};
use overlap_core::mailbox::{mailbox_id, Backend, Env, MemoryBackend, Store};
use overlap_core::ops::SerialPool;
use overlap_core::session::Secrets;
use overlap_core::terms::{Field, Mode, Role, Terms};

#[derive(Clone)]
struct TestEnv(Rc<Cell<u64>>);

impl Env for TestEnv {
    async fn sleep(&self, ms: u64) {
        self.0.set(self.0.get() + ms);
        let mut yielded = false;
        std::future::poll_fn(|cx| {
            if yielded {
                Poll::Ready(())
            } else {
                yielded = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await
    }
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

fn join2<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let mut a = pin!(a);
    let mut b = pin!(b);
    let (mut ra, mut rb) = (None, None);
    pollster::block_on(std::future::poll_fn(|cx| {
        if ra.is_none() {
            if let Poll::Ready(v) = a.as_mut().poll(cx) {
                ra = Some(v);
            }
        }
        if rb.is_none() {
            if let Poll::Ready(v) = b.as_mut().poll(cx) {
                rb = Some(v);
            }
        }
        if ra.is_some() && rb.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }));
    (ra.unwrap(), rb.unwrap())
}

const INVITER: &str = "\
client_id,ssn,first,last,dob,zip,case_manager
c1,123-45-6781,Ann,Lee,1990-03-04,20001,M. Ortiz
c2,123-45-6782,Bob,Ray,1985-07-21,20002,J. Chen
c3,,Cy,Fox,1970-01-15,20003,J. Chen
c4,123-45-6784,Di,Kim,2001-12-31,20004,M. Ortiz
c5,123-45-6785,Ed,Wu,1999-09-09,20005,A. Park
";

// p1 = c1 by ssn; p2 = c2 by name+dob (ssn typo); p3 = c3 by first+dob+zip (last name changed);
// p4 matches nobody; p5 has c5's name and dob but a different ssn and zip: matches by name+dob.
const ACCEPTOR: &str = "\
person,SSN,First Name,Last Name,Date of Birth,ZIP,enrolled
p1,123456781,ANN,LEE,03/04/1990,20001,2024-01-02
p2,123-45-6799,Bob,Ray,7/21/1985,20002,2024-02-03
p3,,Cy,Fox-Hill,1970-01-15,20003,2024-03-04
p4,555-12-3456,Zed,Zim,1960-06-06,99999,2024-04-05
p5,234-56-7890,Ed,Wu,1999-09-09,30000,2024-05-06
";

fn terms() -> Terms {
    let mut t = Terms::default_match();
    t.purpose = "test".into();
    t.min_bucket = 8;
    t.send.inviter = vec!["case manager".into()];
    t.send.acceptor = vec!["enrolled".into()];
    t
}

fn columns(table: &csv::Table, id: &str, send: &[(&str, &str)]) -> Columns {
    Columns {
        fields: guess(&table.header),
        send: send.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        id: Some(id.into()),
    }
}

struct Pair {
    backend: MemoryBackend,
    env: TestEnv,
}

impl Pair {
    fn new() -> Pair {
        Pair { backend: MemoryBackend::default(), env: TestEnv(Rc::new(Cell::new(0))) }
    }

    fn run(&self, ti: &Terms, ta: &Terms, si: &Secrets, sa: &Secrets) -> (Result<Outcome, Error>, Result<Outcome, Error>) {
        let (inv, acc) = (csv::parse(INVITER).unwrap(), csv::parse(ACCEPTOR).unwrap());
        let ci = columns(&inv, "client_id", &[("case manager", "case_manager")]);
        let ca = columns(&acc, "person", &[("enrolled", "enrolled")]);
        let opts = RunOptions { timeout_ms: 60_000, idle_ms: 60_000 };
        let pi = Party { role: Role::Inviter, terms: ti, table: &inv, columns: &ci, max_year: 2026 };
        let pa = Party { role: Role::Acceptor, terms: ta, table: &acc, columns: &ca, max_year: 2026 };
        join2(
            run(&pi, si, &self.backend, &self.env, &SerialPool, &opts),
            run(&pa, sa, &self.backend, &self.env, &SerialPool, &opts),
        )
    }
}

fn secrets(b: u8) -> Secrets {
    Secrets { current: [b; 32], previous: None }
}

#[test]
fn matches_cascade_and_payload_for_matches_only() {
    let p = Pair::new();
    let t = terms();
    let (i, a) = p.run(&t, &t, &secrets(1), &secrets(1));
    let (i, a) = (i.unwrap(), a.unwrap());

    let got: Vec<(usize, usize, Vec<String>)> = i.matches.iter().map(|m| (m.row, m.level, m.received.clone())).collect();
    assert_eq!(
        got,
        vec![
            (0, 0, vec!["2024-01-02".into()]),
            (1, 1, vec!["2024-02-03".into()]),
            (2, 2, vec!["2024-03-04".into()]),
            (4, 1, vec!["2024-05-06".into()]),
        ]
    );
    let got_a: Vec<(usize, Vec<String>)> = a.matches.iter().map(|m| (m.row, m.received.clone())).collect();
    assert_eq!(
        got_a,
        vec![
            (0, vec!["M. Ortiz".into()]),
            (1, vec!["J. Chen".into()]),
            (2, vec!["J. Chen".into()]),
            (4, vec!["A. Park".into()]),
        ]
    );
    // Neither side sent payload for a row outside the matches; p4 and c4 got nothing.
    assert_eq!(i.stats.rows_sent, 4);
    assert_eq!(a.stats.rows_sent, 4);
    assert_eq!(i.stats.pair_hash, a.stats.pair_hash);
    assert_eq!(i.stats.bucket, 8);
    assert_eq!(i.next_secret, a.next_secret);
    assert_ne!(i.next_secret, [1; 32]);

    // Each side left at most its final message and no hello behind.
    let left = p.backend.names(&mailbox_id(&[1; 32]));
    assert!(left.len() <= 2 && left.iter().all(|n| !n.starts_with("hello")), "{left:?}");

    let out = overlap_core::output::result_csv(&t, Role::Inviter, &csv::parse(INVITER).unwrap(),
        &columns(&csv::parse(INVITER).unwrap(), "client_id", &[]), &i, true);
    assert!(out.starts_with("client_id,matched_on,partner_enrolled\r\nc1,ssn,2024-01-02\r\n"), "{out}");
}

#[test]
fn count_mode_reveals_one_number() {
    let p = Pair::new();
    let mut t = Terms::default_match();
    t.mode = Mode::Count;
    t.keys = vec![vec![Field::Last, Field::First, Field::Dob]];
    t.min_bucket = 8;
    let (i, a) = p.run(&t, &t, &secrets(2), &secrets(2));
    let (i, a) = (i.unwrap(), a.unwrap());
    // Ann Lee, Bob Ray and Ed Wu share last+first+dob; Cy Fox changed last name.
    assert_eq!(i.count, Some(3));
    assert_eq!(a.count, Some(3));
    assert!(i.matches.is_empty() && a.matches.is_empty());
}

#[test]
fn different_secrets_never_meet() {
    // Each secret derives its own mailbox, so a wrong secret means the partner never arrives.
    let p = Pair::new();
    let t = terms();
    let (i, a) = p.run(&t, &t, &secrets(3), &Secrets { current: [4; 32], previous: Some([5; 32]) });
    assert!(matches!(i, Err(Error::Timeout(_))), "{i:?}");
    assert!(matches!(a, Err(Error::Timeout(_))), "{a:?}");
}

#[test]
fn an_impostor_without_the_secret_is_refused() {
    // Someone who can write to the mailbox, but does not hold the secret, poses as the acceptor.
    let p = Pair::new();
    let t = terms();
    let inv = csv::parse(INVITER).unwrap();
    let ci = columns(&inv, "client_id", &[("case manager", "case_manager")]);
    let pi = Party { role: Role::Inviter, terms: &t, table: &inv, columns: &ci, max_year: 2026 };
    let store = p.backend.open(&mailbox_id(&[10; 32])).unwrap();
    let impostor = async {
        let isid = loop {
            if let Some(h) = store.get("hello-i", 0).await.unwrap() {
                break h[12..20].to_vec();
            }
            p.env.sleep(10).await;
        };
        let mut hello = b"OVL1".to_vec();
        hello.extend_from_slice(&1u32.to_be_bytes());
        hello.extend_from_slice(&1u32.to_be_bytes());
        hello.extend_from_slice(&[0xab; 8]);
        hello.extend_from_slice(x25519_public().as_slice());
        store.put("hello-a", &hello).await.unwrap();
        store.put("a-abababababababab-0", &[isid.as_slice(), &[0u8; 32]].concat()).await.unwrap();
    };
    let opts = RunOptions { timeout_ms: 5_000, idle_ms: 5_000 };
    let (r, ()) = join2(run(&pi, &secrets(10), &p.backend, &p.env, &SerialPool, &opts), impostor);
    assert!(matches!(r, Err(Error::WrongSecret)), "{:?}", r.err());
    // The inviter wrote nothing past its hello and key confirmation.
    let names = p.backend.names(&mailbox_id(&[10; 32]));
    assert!(names.iter().all(|n| n.starts_with("hello") || n.ends_with("-0")), "{names:?}");
}

fn x25519_public() -> [u8; 32] {
    // Any valid curve point that is not low order; the impostor does not need its private key.
    let mut k = [9u8; 32];
    k[31] &= 0x7f;
    k
}

#[test]
fn mismatched_terms_stop_the_run() {
    let p = Pair::new();
    let ti = terms();
    let mut ta = terms();
    ta.send.acceptor.clear();
    let (i, a) = p.run(&ti, &ta, &secrets(6), &secrets(6));
    assert!(i.unwrap_err().to_string().contains("terms differ"));
    assert!(a.unwrap_err().to_string().contains("terms differ"));
}

#[test]
fn an_interrupted_run_heals() {
    // The acceptor stored the next secret; the inviter did not.
    let p = Pair::new();
    let t = terms();
    let si = secrets(7);
    let sa = Secrets { current: [8; 32], previous: Some([7; 32]) };
    let (i, a) = p.run(&t, &t, &si, &sa);
    let (i, a) = (i.unwrap(), a.unwrap());
    assert!(a.used_previous && !i.used_previous);
    assert_eq!(i.next_secret, a.next_secret);
}

#[test]
fn a_tampered_message_is_refused() {
    // A hostile mailbox flips one bit of the inviter's first data frame.
    struct Hostile(MemoryBackend);
    struct HostileStore(<MemoryBackend as Backend>::Store);
    impl Backend for Hostile {
        type Store = HostileStore;
        fn open(&self, id: &str) -> Result<HostileStore, Error> {
            Ok(HostileStore(self.0.open(id)?))
        }
    }
    impl Store for HostileStore {
        async fn put(&self, name: &str, data: &[u8]) -> Result<(), Error> {
            let mut d = data.to_vec();
            if name.starts_with("i-") && name.ends_with("-1") {
                let last = d.len() - 1;
                d[last] ^= 1;
            }
            self.0.put(name, &d).await
        }
        async fn get(&self, name: &str, w: u64) -> Result<Option<Vec<u8>>, Error> {
            self.0.get(name, w).await
        }
        async fn del(&self, name: &str) -> Result<(), Error> {
            self.0.del(name).await
        }
        async fn list(&self, prefix: &str) -> Result<Vec<String>, Error> {
            self.0.list(prefix).await
        }
    }
    let env = TestEnv(Rc::new(Cell::new(0)));
    let backend = Hostile(MemoryBackend::default());
    let t = terms();
    let s = secrets(9);
    let (inv, acc) = (csv::parse(INVITER).unwrap(), csv::parse(ACCEPTOR).unwrap());
    let ci = columns(&inv, "client_id", &[("case manager", "case_manager")]);
    let ca = columns(&acc, "person", &[("enrolled", "enrolled")]);
    let opts = RunOptions { timeout_ms: 5_000, idle_ms: 5_000 };
    let pi = Party { role: Role::Inviter, terms: &t, table: &inv, columns: &ci, max_year: 2026 };
    let pa = Party { role: Role::Acceptor, terms: &t, table: &acc, columns: &ca, max_year: 2026 };
    let (i, a) = join2(
        run(&pi, &s, &backend, &env, &SerialPool, &opts),
        run(&pa, &s, &backend, &env, &SerialPool, &opts),
    );
    let a = a.unwrap_err();
    assert!(a.to_string().contains("failed authentication"), "{a}");
    assert!(i.is_err());
}

