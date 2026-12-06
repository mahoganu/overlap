//! One exchange, run on a background thread. The window sends it the person's decision and
//! shows the events it reports. Every run ends with exactly one `Done` or `Failed`.

use crate::{load, net};
use overlap_core::code;
use overlap_core::csv::Table;
use overlap_core::error::{Error, Result};
use overlap_core::exchange::{self, Plan};
use overlap_core::fields::Mapping;
use overlap_core::output::results_csv;
use overlap_core::session::{handshake, Role};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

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
    cancel: Arc<net::Cancel>,
}

impl Job {
    pub fn decide(&self, agree: bool) {
        let _ = self.decision.send(agree);
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        let _ = self.decision.send(false);
    }
}

pub fn spawn(relay: String, side: Side, table: Arc<Table>, mapping: Mapping, wake: impl Fn() + Send + 'static) -> Job {
    let (ev_tx, events) = channel();
    let (decision, dec_rx) = channel();
    let cancel = Arc::new(net::Cancel::default());
    let job = Job { events, decision, cancel: cancel.clone() };
    std::thread::spawn(move || {
        let send = |e: Event| {
            let _ = ev_tx.send(e);
            wake();
        };
        let result = catch_unwind(AssertUnwindSafe(|| run(&relay, side, &table, &mapping, &cancel, &dec_rx, &send)));
        match result {
            Ok(Ok(())) => {}
            Ok(Err(_)) if cancel.is_cancelled() => send(Event::Failed(Error::Cancelled.to_string())),
            Ok(Err(e)) => send(Event::Failed(e.to_string())),
            Err(_) => send(Event::Failed(
                "Something went wrong inside Overlap, so the exchange stopped. Please start again.".into(),
            )),
        }
    });
    job
}

fn run(
    relay: &str,
    side: Side,
    table: &Table,
    mapping: &Mapping,
    cancel: &Arc<net::Cancel>,
    decisions: &Receiver<bool>,
    send: &dyn Fn(Event),
) -> Result<()> {
    let offer = exchange::make_offer(table, mapping)?;
    let status = |s: &str| send(Event::Status(s.into()));
    let stop_if_cancelled = || if cancel.is_cancelled() { Err(Error::Cancelled) } else { Ok(()) };
    let (link, role, code) = match side {
        Side::Start => {
            status("Getting a code");
            let (mut link, room) = net::create(relay, cancel)?;
            stop_if_cancelled()?;
            let code = code::new_code(room);
            send(Event::Code(code.clone()));
            status("Waiting for your partner to type the code");
            link.wait_paired()?;
            (link, Role::Start, code)
        }
        Side::Join(typed) => {
            let (room, code) = code::parse(&typed).ok_or_else(|| Error::Usage(code::HELP.into()))?;
            status("Connecting");
            let link = net::join(relay, room, cancel)?;
            (link, Role::Join, code)
        }
    };
    stop_if_cancelled()?;
    status("Checking the code");
    let mut s = handshake(link, role, &code)?;
    let plan = exchange::agree(&mut s, &offer)?;
    send(Event::Review(plan.clone()));
    let yes = decisions.recv().unwrap_or(false);
    if yes {
        status("Waiting for your partner to agree");
    }
    exchange::consent(&mut s, yes).map_err(|e| match e {
        Error::Network(_) => Error::Network("Your partner left before agreeing. Nothing was shared.".into()),
        e => e,
    })?;
    let out = exchange::run(&mut s, &plan, table, mapping, load::current_year(), &|m| status(m))?;
    // Report before closing the connection, which can take a moment.
    send(Event::Done { matched: out.matches.len(), ambiguous: out.ambiguous, csv: results_csv(table, &plan, &out) });
    Ok(())
}
