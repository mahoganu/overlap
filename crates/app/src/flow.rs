//! One exchange, run on a background thread. The window sends it the person's decision and
//! shows the events it reports.

use crate::{load, net};
use overlap_core::code;
use overlap_core::csv::Table;
use overlap_core::error::{Error, Result};
use overlap_core::exchange::{self, Plan};
use overlap_core::fields::Mapping;
use overlap_core::output::results_csv;
use overlap_core::session::{handshake, Role};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub enum Side {
    Start,
    Join(String),
}

pub enum Event {
    /// Read this to the partner.
    Code(String),
    Status(String),
    /// Both sides are connected; ask the person to agree.
    Review(Plan),
    Done { matched: usize, ambiguous: usize, csv: String },
    Failed(String),
}

pub struct Job {
    pub events: Receiver<Event>,
    decision: Sender<bool>,
    cancel: Arc<Mutex<Option<net::Cancel>>>,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    pub fn decide(&self, agree: bool) {
        let _ = self.decision.send(agree);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.decision.send(false);
        if let Some(c) = self.cancel.lock().unwrap().as_ref() {
            c.cancel();
        }
    }
}

pub fn spawn(relay: String, side: Side, table: Table, mapping: Mapping, wake: impl Fn() + Send + 'static) -> Job {
    let (ev_tx, events) = channel();
    let (decision, dec_rx) = channel();
    let cancel = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(AtomicBool::new(false));
    let job = Job { events, decision, cancel: cancel.clone(), cancelled: cancelled.clone() };
    std::thread::spawn(move || {
        let send = |e: Event| {
            let _ = ev_tx.send(e);
            wake();
        };
        let result = run(&relay, side, &table, &mapping, &cancel, &dec_rx, &send);
        match result {
            Ok(e) => send(e),
            Err(_) if cancelled.load(Ordering::SeqCst) => send(Event::Failed("Cancelled. Nothing was shared.".into())),
            Err(e) => send(Event::Failed(e.to_string())),
        }
    });
    job
}

fn run(
    relay: &str,
    side: Side,
    table: &Table,
    mapping: &Mapping,
    cancel: &Mutex<Option<net::Cancel>>,
    decisions: &Receiver<bool>,
    send: &dyn Fn(Event),
) -> Result<Event> {
    let offer = exchange::make_offer(table, mapping)?;
    let status = |s: &str| send(Event::Status(s.into()));
    let (link, role, code) = match side {
        Side::Start => {
            status("Getting a code");
            let (mut link, room, c) = net::create(relay)?;
            *cancel.lock().unwrap() = Some(c);
            let code = code::new_code(room);
            send(Event::Code(code.clone()));
            status("Waiting for your partner to type the code");
            link.wait_paired()?;
            (link, Role::Start, code)
        }
        Side::Join(typed) => {
            let (room, code) = code::parse(&typed).ok_or_else(|| {
                Error::Usage("That doesn't look like a code. It's a number and two words, like 4127-acorn-wiry.".into())
            })?;
            status("Connecting");
            let (link, c) = net::join(relay, room)?;
            *cancel.lock().unwrap() = Some(c);
            (link, Role::Join, code)
        }
    };
    status("Checking the code");
    let mut s = handshake(link, role, &code)?;
    let plan = exchange::agree(&mut s, &offer)?;
    send(Event::Review(plan.clone()));
    let yes = decisions.recv().unwrap_or(false);
    if yes {
        status("Waiting for your partner to agree");
    }
    exchange::consent(&mut s, yes)?;
    let out = exchange::run(&mut s, &plan, table, mapping, load::current_year(), &|m| status(m))?;
    Ok(Event::Done { matched: out.matches.len(), ambiguous: out.ambiguous, csv: results_csv(table, &plan, &out) })
}
