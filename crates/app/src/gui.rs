//! The window: Start or Join, pick a spreadsheet, confirm the columns, read or type a code,
//! agree, save the results. Styled after hyperborea's INDUSTRIAL design system (theme.rs).

use crate::flow::{self, Event, Job, Side};
use crate::load;
use crate::theme::{self as t, label, text};
use eframe::egui::{self, Margin, RichText};
use overlap_core::code;
use overlap_core::csv::Table;
use overlap_core::exchange::Plan;
use overlap_core::fields::{detect, key_label, keys_for, unreadable, Field, Mapping};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

/// The relay compiled into release builds; OVERLAP_RELAY overrides it at run time.
pub const DEFAULT_RELAY: &str = match option_env!("OVERLAP_RELAY") {
    Some(r) => r,
    None => "ws://127.0.0.1:8787",
};

pub fn run() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Overlap")
            .with_inner_size([840.0, 760.0])
            .with_min_inner_size([600.0, 560.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()),
        ..Default::default()
    };
    eframe::run_native(
        "Overlap",
        opts,
        Box::new(|cc| {
            t::install(&cc.egui_ctx);
            Ok(Box::new(App::default()))
        }),
    )
}

struct Loaded {
    name: String,
    path: PathBuf,
    table: Arc<Table>,
}

type Choices = BTreeMap<Field, Option<usize>>;

struct Setup {
    join: bool,
    code: String,
    file: Option<Loaded>,
    fields: BTreeMap<Field, Option<usize>>,
    share: BTreeSet<usize>,
    error: Option<String>,
    /// Unreadable-value counts, and the field choices they were computed for.
    unreadable: Option<(Choices, Vec<(Field, usize)>)>,
}

struct Running {
    job: Option<Job>,
    setup: Box<Setup>,
    code: Option<String>,
    status: String,
    review: Option<Plan>,
    decided: bool,
    agreed: bool,
}

struct Finished {
    matched: usize,
    ambiguous: usize,
    csv: String,
    input: PathBuf,
    saved: Option<Result<String, String>>,
    confirm_discard: bool,
}

enum Screen {
    Home,
    Setup(Box<Setup>),
    Running(Box<Running>),
    Finished(Finished),
    Failed(String, Option<Box<Setup>>),
}

struct App {
    screen: Screen,
    relay: String,
}

impl Default for App {
    fn default() -> Self {
        #[cfg(debug_assertions)]
        let screen = preview().unwrap_or(Screen::Home);
        #[cfg(not(debug_assertions))]
        let screen = Screen::Home;
        App { screen, relay: std::env::var("OVERLAP_RELAY").unwrap_or_else(|_| DEFAULT_RELAY.into()) }
    }
}

/// Debug builds only: OVERLAP_PREVIEW=setup|join|code|review|done|failed opens that screen with
/// sample data, so each screen can be checked.
#[cfg(debug_assertions)]
fn preview() -> Option<Screen> {
    let which = std::env::var("OVERLAP_PREVIEW").ok()?;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/clinic.csv");
    let mut setup = Setup::new(which == "join");
    setup.load(path.clone()).ok()?;
    setup.share.insert(setup.file.as_ref()?.table.column("Case Manager")?);
    setup.code = "41273-acorn-wiry".into();
    let plan = Plan {
        keys: overlap_core::fields::KEYS[..3].iter().map(|k| k.to_vec()).collect(),
        my_share: vec!["Case Manager".into()],
        their_share: vec!["bed".into()],
        my_bucket: 1024,
        their_bucket: 1 << 21,
    };
    let running = |review: Option<Plan>, setup: Setup| Running {
        job: None,
        setup: Box::new(setup),
        code: Some("41273-acorn-wiry".into()),
        status: "Waiting for your partner to type the code".into(),
        review,
        decided: false,
        agreed: false,
    };
    Some(match which.as_str() {
        "setup" | "join" => Screen::Setup(Box::new(setup)),
        "code" => Screen::Running(Box::new(running(None, setup))),
        "review" => Screen::Running(Box::new(running(Some(plan), setup))),
        "done" => Screen::Finished(Finished {
            matched: 1420,
            ambiguous: 3,
            csv: String::new(),
            input: path,
            saved: None,
            confirm_discard: false,
        }),
        "failed" => Screen::Failed(overlap_core::Error::WrongCode.to_string(), Some(Box::new(setup))),
        _ => Screen::Home,
    })
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut next = None;
        if let Screen::Running(r) = &mut self.screen {
            if let Some(job) = &r.job {
                loop {
                    match job.events.try_recv() {
                        Ok(Event::Code(c)) => r.code = Some(c),
                        Ok(Event::Status(s)) => r.status = s,
                        Ok(Event::Review(p)) => r.review = Some(p),
                        Ok(Event::Done { matched, ambiguous, csv }) => {
                            let input = r.setup.file.as_ref().map(|f| f.path.clone()).unwrap_or_default();
                            next = Some(Screen::Finished(Finished { matched, ambiguous, csv, input, saved: None, confirm_discard: false }));
                            break;
                        }
                        Ok(Event::Failed(m)) => {
                            next = Some(Screen::Failed(m, Some(take_setup(r))));
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            next = Some(Screen::Failed("The exchange stopped unexpectedly. Please try again.".into(), Some(take_setup(r))));
                            break;
                        }
                    }
                }
            }
        }
        if let Some(n) = next.take() {
            self.screen = n;
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t::BG).inner_margin(Margin::symmetric(24, 32))).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let w = ui.available_width().min(t::READ_WIDTH);
                let pad = ((ui.available_width() - w) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        next = match &mut self.screen {
                            Screen::Home => home(ui, &mut self.relay),
                            Screen::Setup(s) => setup(ui, s, &self.relay),
                            Screen::Running(r) => running(ui, r),
                            Screen::Finished(f) => finished(ui, f),
                            Screen::Failed(m, s) => failed(ui, m, s),
                        };
                    });
                });
            });
        });
        if let Some(n) = next {
            self.screen = n;
        }
    }
}

/// The setup a run started from, so "Try again" keeps the file and choices.
fn take_setup(r: &mut Running) -> Box<Setup> {
    std::mem::replace(&mut r.setup, Box::new(Setup::new(false)))
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn keys_text(keys: &[Vec<Field>], sep: &str) -> String {
    keys.iter().map(|k| key_label(k)).collect::<Vec<_>>().join(sep)
}

fn home(ui: &mut egui::Ui, relay: &mut String) -> Option<Screen> {
    t::title(ui, "Overlap");
    ui.label(text(
        "Find the people you and another organization both serve, and share details about only those \
         people. Nothing about anyone else leaves your computer.",
        t::TEXT_2,
    ));
    ui.add_space(16.0);
    let mut next = None;
    if t::row(ui, "Start an exchange", "get a code for your partner  →").clicked() {
        next = Some(Screen::Setup(Box::new(Setup::new(false))));
    }
    if t::row(ui, "Join an exchange", "type the code they gave you  →").clicked() {
        next = Some(Screen::Setup(Box::new(Setup::new(true))));
    }
    ui.add_space(28.0);
    egui::CollapsingHeader::new(label("Connection").color(t::TEXT_3)).show(ui, |ui| {
        ui.label(text("Relay address. You and your partner must use the same one.", t::TEXT_3).size(12.0));
        ui.add(egui::TextEdit::singleline(relay).desired_width(360.0).margin(Margin::symmetric(12, 12)));
    });
    next
}

impl Setup {
    fn new(join: bool) -> Setup {
        Setup {
            join,
            code: String::new(),
            file: None,
            fields: BTreeMap::new(),
            share: BTreeSet::new(),
            error: None,
            unreadable: None,
        }
    }

    fn load(&mut self, path: PathBuf) -> Result<(), String> {
        let table = load::open(&path)?;
        self.fields = Field::ALL.iter().map(|f| (*f, None)).collect();
        for (f, c) in detect(&table.header) {
            self.fields.insert(f, Some(c));
        }
        self.share.clear();
        self.error = None;
        self.unreadable = None;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.file = Some(Loaded { name, path, table: Arc::new(table) });
        Ok(())
    }

    fn mapping(&self) -> Mapping {
        Mapping {
            fields: self.fields.iter().filter_map(|(f, c)| c.map(|c| (*f, c))).collect(),
            share: self.share.iter().copied().collect(),
        }
    }

    /// How many values in each chosen column can't be read, recomputed only when choices change.
    fn unreadable(&mut self) -> &[(Field, usize)] {
        let stale = self.unreadable.as_ref().is_none_or(|(f, _)| *f != self.fields);
        if stale {
            let counts = match &self.file {
                Some(f) => unreadable(&f.table, &self.mapping(), load::current_year()),
                None => vec![],
            };
            self.unreadable = Some((self.fields.clone(), counts));
        }
        &self.unreadable.as_ref().expect("just set").1
    }
}

/// The first rows of the file, one column per field, with a MATCH tag over identifying columns
/// and a SHARE box over the rest. Shown only on this computer.
fn file_head(ui: &mut egui::Ui, table: &Table, fields: &BTreeMap<Field, Option<usize>>, share: &mut BTreeSet<usize>) {
    let matched: BTreeSet<usize> = fields.values().flatten().copied().collect();
    let cell = |v: &str| -> String {
        let s: String = v.chars().take(18).collect();
        if v.chars().count() > 18 { format!("{s}…") } else { s }
    };
    egui::Frame::NONE.fill(t::SURFACE_1).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.spacing_mut().interact_size.y = 24.0;
        egui::ScrollArea::horizontal().id_salt("head").show(ui, |ui| {
            egui::Grid::new("head-grid").spacing([24.0, 6.0]).show(ui, |ui| {
                for i in 0..table.header.len() {
                    if matched.contains(&i) {
                        ui.label(label("Match").size(10.5).color(t::TEXT_3));
                    } else {
                        let mut on = share.contains(&i);
                        let colour = if on { t::TEXT } else { t::TEXT_2 };
                        if ui.checkbox(&mut on, label("Share").size(10.5).color(colour)).changed() {
                            if on {
                                share.insert(i);
                            } else {
                                share.remove(&i);
                            }
                        }
                    }
                }
                ui.end_row();
                for (i, h) in table.header.iter().enumerate() {
                    let c = if matched.contains(&i) || share.contains(&i) { t::TEXT } else { t::TEXT_2 };
                    ui.label(RichText::new(cell(h)).family(t::bold()).color(c));
                }
                ui.end_row();
                for row in table.rows.iter().take(5) {
                    for (i, v) in row.iter().enumerate() {
                        let c = if share.contains(&i) { t::TEXT_2 } else { t::TEXT_3 };
                        ui.label(text(&cell(v), c).size(12.5));
                    }
                    ui.end_row();
                }
            });
        });
    });
    ui.label(text(&format!("First {} of {} rows shown.", table.rows.len().min(5), thousands(table.rows.len())), t::TEXT_3).size(11.5));
}

fn setup(ui: &mut egui::Ui, s: &mut Setup, relay: &str) -> Option<Screen> {
    t::title(ui, if s.join { "Join" } else { "Start" });
    let mut n = 0;
    let mut sec = |ui: &mut egui::Ui, title: &str| {
        n += 1;
        t::section(ui, &format!("{n}  {title}"));
    };
    let mut enter = false;
    if s.join {
        sec(ui, "Code from your partner");
        let r = ui.add(
            egui::TextEdit::singleline(&mut s.code)
                .hint_text("41273-acorn-wiry")
                .font(egui::FontId::new(18.0, egui::FontFamily::Monospace))
                .desired_width(320.0)
                .margin(Margin::symmetric(12, 10)),
        );
        enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    sec(ui, "Your spreadsheet");
    ui.horizontal(|ui| {
        if t::secondary(ui, "Choose file").clicked() {
            let picked = rfd::FileDialog::new()
                .add_filter("Spreadsheets", &["csv", "xlsx", "xls", "xlsm", "xlsb", "ods", "tsv", "txt"])
                .pick_file();
            if let Some(path) = picked {
                if let Err(e) = s.load(path) {
                    s.error = Some(e);
                }
            }
        }
        if let Some(f) = &s.file {
            ui.label(text(&f.name, t::TEXT));
            ui.label(text(&format!("{} people · {} columns", thousands(f.table.rows.len()), f.table.header.len()), t::TEXT_3).size(12.0));
        }
    });

    let mut next = None;
    if let Some(table) = s.file.as_ref().map(|f| f.table.clone()) {
        sec(ui, "Columns that identify people");
        egui::Grid::new("fields").num_columns(2).spacing([20.0, 6.0]).min_col_width(150.0).show(ui, |ui| {
            ui.label(label("Field").color(t::TEXT_3));
            ui.label(label("Your column").color(t::TEXT_3));
            ui.end_row();
            for f in Field::ALL {
                let current = s.fields.get(&f).copied().flatten();
                ui.label(text(f.label(), if current.is_some() { t::TEXT } else { t::TEXT_3 }));
                let shown = current.map_or("—".to_string(), |c| table.header[c].clone());
                let mut chosen = current;
                egui::ComboBox::from_id_salt(f.label()).selected_text(shown).width(240.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut chosen, None, "Not in my file");
                    for (i, h) in table.header.iter().enumerate() {
                        ui.selectable_value(&mut chosen, Some(i), h);
                    }
                });
                if chosen != current {
                    s.fields.insert(f, chosen);
                    if let Some(c) = chosen {
                        s.share.remove(&c);
                        for (g, v) in s.fields.iter_mut() {
                            if *g != f && *v == Some(c) {
                                *v = None;
                            }
                        }
                    }
                }
                ui.end_row();
            }
        });
        let have: BTreeSet<Field> = s.fields.iter().filter(|(_, c)| c.is_some()).map(|(f, _)| *f).collect();
        let keys = keys_for(&have);
        ui.add_space(4.0);
        if keys.is_empty() {
            t::status(ui, t::WARN, "Not enough to match on", "Add an SSN, or last name, first name and date of birth.", false);
        } else {
            ui.label(text(&format!("Matches on {}.", keys_text(&keys, " · ")), t::TEXT_3).size(12.0));
        }
        let rows = table.rows.len();
        for (f, bad) in s.unreadable().to_vec() {
            t::status(
                ui,
                t::WARN,
                "Unreadable values",
                &format!("{}: {} of {} couldn't be read, so those people can only match on other details.", f.label(), thousands(bad), thousands(rows)),
                false,
            );
        }

        sec(ui, "Share for people you both have (optional)");
        ui.label(text(
            "Tick any columns to send to your partner, for the people on both lists only. MATCH columns are only used to find \
             those people and are never sent in readable form.",
            t::TEXT_3,
        ).size(12.0));
        file_head(ui, &table, &s.fields, &mut s.share);
        ui.add_space(20.0);
        let ready = !keys.is_empty() && (!s.join || !s.code.trim().is_empty());
        let mut go = false;
        ui.horizontal(|ui| {
            if t::ghost(ui, "Back").clicked() {
                next = Some(Screen::Home);
            }
            go = t::primary(ui, if s.join { "Connect" } else { "Get code" }, ready).clicked();
        });
        if (go || (enter && ready)) && next.is_none() {
            if s.join && code::parse(&s.code).is_none() {
                s.error = Some(code::HELP.into());
            } else {
                let mapping = s.mapping();
                match mapping.check(&table) {
                    Ok(()) => {
                        s.error = None;
                        let ctx = ui.ctx().clone();
                        let side = if s.join { Side::Join(s.code.clone()) } else { Side::Start };
                        let job = flow::spawn(relay.to_string(), side, table, mapping, move || ctx.request_repaint());
                        let setup = std::mem::replace(s, Setup::new(false));
                        next = Some(Screen::Running(Box::new(Running {
                            job: Some(job),
                            setup: Box::new(setup),
                            code: None,
                            status: "Starting".into(),
                            review: None,
                            decided: false,
                            agreed: false,
                        })));
                    }
                    Err(e) => s.error = Some(e.to_string()),
                }
            }
        }
    } else {
        ui.add_space(20.0);
        if t::ghost(ui, "Back").clicked() {
            next = Some(Screen::Home);
        }
    }
    if let Some(e) = &s.error {
        ui.add_space(8.0);
        t::error_banner(ui, "Can't use this", e);
    }
    next
}

fn list(items: &[String]) -> String {
    items.iter().map(|s| format!("\u{201c}{s}\u{201d}")).collect::<Vec<_>>().join(", ")
}

fn running(ui: &mut egui::Ui, r: &mut Running) -> Option<Screen> {
    if let Some(plan) = &r.review {
        t::title(ui, "Ready");
        t::section(ui, "What happens");
        t::plate(ui, |ui| {
            let line = |ui: &mut egui::Ui, s: &str| {
                ui.label(text(&format!("▪  {s}"), t::TEXT));
            };
            line(ui, "You both learn which people are on both lists, and nothing about anyone else.");
            line(ui, &format!("People are matched on {}.", keys_text(&plan.keys, ", or else ")));
            line(ui, &if plan.their_share.is_empty() {
                "You receive no other details.".to_string()
            } else {
                format!("You receive {} for those people.", list(&plan.their_share))
            });
            line(ui, &if plan.my_share.is_empty() {
                "Your partner receives no other details from your file.".to_string()
            } else {
                format!("Your partner receives {} for those people.", list(&plan.my_share))
            });
            line(ui, &format!("Your partner's list has up to {} people; yours up to {}.", thousands(plan.their_bucket), thousands(plan.my_bucket)));
        });
        if plan.their_bucket >= 16 * plan.my_bucket && plan.their_bucket >= 1 << 16 {
            ui.add_space(8.0);
            t::status(
                ui,
                t::WARN,
                "Much larger list",
                "Your partner's list is far bigger than yours. A large list lets a dishonest partner test whether \
                 specific people are on yours. Only agree if you expect them to have this many records.",
                false,
            );
        }
        ui.add_space(16.0);
        if !r.decided {
            ui.horizontal(|ui| {
                if t::ghost(ui, "Cancel").clicked() {
                    r.decided = true;
                    if let Some(j) = &r.job {
                        j.decide(false);
                    }
                }
                if t::primary(ui, "Agree", true).clicked() {
                    r.decided = true;
                    r.agreed = true;
                    if let Some(j) = &r.job {
                        j.decide(true);
                    }
                }
            });
            return None;
        }
    } else if !r.setup.join {
        t::title(ui, "Your code");
        if let Some(code) = &r.code {
            ui.label(text("Read this to your partner, for example over the phone.", t::TEXT_2));
            ui.add_space(4.0);
            t::plate(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(code).family(t::xbold()).size(40.0).extra_letter_spacing(2.0).color(t::TEXT));
                    ui.add_space(12.0);
                    if t::secondary(ui, "Copy").clicked() {
                        ui.ctx().copy_text(code.clone());
                    }
                });
            });
            ui.label(text("They open Overlap, choose Join an exchange, and type it in. It works once.", t::TEXT_3).size(12.0));
        }
        ui.add_space(12.0);
    } else {
        t::title(ui, "Connecting");
    }
    t::status(ui, t::OK, "Working", &r.status, true);
    ui.add_space(16.0);
    if t::ghost(ui, "Cancel").clicked() {
        if let Some(j) = &r.job {
            j.cancel();
        }
        let msg = if r.agreed {
            "Stopped. Anything already sent to your partner can't be recalled."
        } else {
            "Cancelled. Nothing was shared."
        };
        return Some(Screen::Failed(msg.into(), Some(take_setup(r))));
    }
    None
}

fn finished(ui: &mut egui::Ui, f: &mut Finished) -> Option<Screen> {
    t::title(ui, "Done");
    if f.matched == 0 {
        ui.label(text("No one is on both lists.", t::TEXT).size(18.0));
    } else {
        let people = if f.matched == 1 { "person is" } else { "people are" };
        ui.horizontal(|ui| {
            ui.label(RichText::new(thousands(f.matched)).family(t::xbold()).size(56.0).color(t::TEXT));
            ui.label(text(&format!("{people} on both lists."), t::TEXT_2).size(18.0));
        });
    }
    if f.ambiguous > 0 {
        ui.label(text(
            &format!("{} more possible matches were left out because their details matched more than one person.", thousands(f.ambiguous)),
            t::TEXT_3,
        ).size(12.0));
    }
    ui.add_space(16.0);
    let mut next = None;
    let unsaved = f.matched > 0 && !matches!(f.saved, Some(Ok(_)));
    ui.horizontal(|ui| {
        let leave = if f.confirm_discard { "Discard results" } else { "Start over" };
        if t::ghost(ui, leave).clicked() {
            if unsaved && !f.confirm_discard {
                f.confirm_discard = true;
            } else {
                next = Some(Screen::Home);
            }
        }
        if f.matched > 0 && t::primary(ui, "Save results", true).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("overlap-results.csv").save_file() {
                f.confirm_discard = false;
                f.saved = Some(if path == f.input {
                    Err("That's your original spreadsheet. Choose another name so it isn't replaced.".into())
                } else {
                    // A byte-order mark lets Excel open the file as UTF-8.
                    let bytes = [&b"\xEF\xBB\xBF"[..], f.csv.as_bytes()].concat();
                    std::fs::write(&path, bytes).map(|()| path.display().to_string()).map_err(|e| format!("Couldn't save: {e}"))
                });
            }
        }
    });
    if f.confirm_discard {
        ui.label(text("The results aren't saved. The code worked once, so leaving means running the exchange again.", t::WARN));
    }
    match &f.saved {
        Some(Ok(p)) => t::status(ui, t::OK, "Saved", p, false),
        Some(Err(e)) => t::error_banner(ui, "Not saved", e),
        None => {}
    }
    if f.matched > 0 {
        ui.add_space(12.0);
        ui.label(text(
            "The results list your own rows that matched, how they matched, and anything your partner shared. \
             Keep the file as private as your original spreadsheet.",
            t::TEXT_3,
        ).size(12.0));
    }
    next
}

fn failed(ui: &mut egui::Ui, msg: &str, setup: &mut Option<Box<Setup>>) -> Option<Screen> {
    t::title(ui, "Stopped");
    t::error_banner(ui, "Exchange stopped", msg);
    ui.add_space(16.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if t::ghost(ui, "Start over").clicked() {
            next = Some(Screen::Home);
        }
        if setup.as_ref().is_some_and(|s| s.file.is_some()) && t::primary(ui, "Try again", true).clicked() {
            next = setup.take().map(Screen::Setup);
        }
    });
    next
}
