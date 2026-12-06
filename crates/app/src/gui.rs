//! The window: Start or Join, pick a spreadsheet, confirm the columns, read or type a code,
//! agree, save the results. Styled after hyperborea's INDUSTRIAL design system (theme.rs).

use crate::flow::{self, Event, Job, Side};
use crate::load;
use crate::theme::{self as t, label, text};
use eframe::egui::{self, Margin, RichText};
use overlap_core::csv::Table;
use overlap_core::exchange::Plan;
use overlap_core::fields::{detect, key_label, keys_for, Field, Mapping};
use std::collections::{BTreeMap, BTreeSet};

/// The relay compiled into release builds; OVERLAP_RELAY overrides it at run time.
pub const DEFAULT_RELAY: &str = match option_env!("OVERLAP_RELAY") {
    Some(r) => r,
    None => "ws://127.0.0.1:8787",
};

pub fn run() -> eframe::Result {
    #[allow(unused_mut)]
    let mut opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Overlap")
            .with_inner_size([840.0, 760.0])
            .with_min_inner_size([600.0, 560.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()),
        ..Default::default()
    };
    #[cfg(feature = "screenshot")]
    {
        opts.renderer = eframe::Renderer::Glow;
    }
    eframe::run_native(
        "Overlap",
        opts,
        Box::new(|cc| {
            t::install(&cc.egui_ctx);
            Ok(Box::new(App::default()))
        }),
    )
}

struct Setup {
    join: bool,
    code: String,
    file: Option<(String, Table)>,
    fields: BTreeMap<Field, Option<usize>>,
    share: BTreeSet<usize>,
    error: Option<String>,
}

struct Running {
    /// None only in debug previews.
    job: Option<Job>,
    join: bool,
    code: Option<String>,
    status: String,
    review: Option<Plan>,
    decided: bool,
}

struct Finished {
    matched: usize,
    ambiguous: usize,
    csv: String,
    saved: Option<Result<String, String>>,
}

enum Screen {
    Home,
    Setup(Box<Setup>),
    Running(Box<Running>),
    Finished(Finished),
    Failed(String),
}

struct App {
    screen: Screen,
    relay: String,
}

impl Default for App {
    fn default() -> Self {
        let screen = if cfg!(debug_assertions) { preview() } else { None };
        App {
            screen: screen.unwrap_or(Screen::Home),
            relay: std::env::var("OVERLAP_RELAY").unwrap_or_else(|_| DEFAULT_RELAY.into()),
        }
    }
}

/// Debug builds only: OVERLAP_PREVIEW=setup|code|review|done|failed opens that screen with sample
/// data, so each screen can be checked (EFRAME_SCREENSHOT_TO saves a picture of it).
fn preview() -> Option<Screen> {
    let which = std::env::var("OVERLAP_PREVIEW").ok()?;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/clinic.csv");
    let table = load::open(&path).ok()?;
    let mut setup = Setup::new(which == "join");
    setup.fields = Field::ALL.iter().map(|f| (*f, None)).collect();
    for (f, c) in detect(&table.header) {
        setup.fields.insert(f, Some(c));
    }
    setup.share.insert(table.column("Case Manager")?);
    setup.file = Some(("clinic.csv".into(), table));
    setup.code = "4127-acorn-wiry".into();
    let plan = Plan {
        keys: overlap_core::fields::KEYS[..3].iter().map(|k| k.to_vec()).collect(),
        my_share: vec!["Case Manager".into()],
        their_share: vec!["bed".into()],
        my_bucket: 1024,
        their_bucket: 1024,
    };
    let running = |review: Option<Plan>| Running {
        job: None,
        join: false,
        code: Some("4127-acorn-wiry".into()),
        status: "Waiting for your partner to type the code".into(),
        review,
        decided: false,
    };
    Some(match which.as_str() {
        "setup" | "join" => Screen::Setup(Box::new(setup)),
        "code" => Screen::Running(Box::new(running(None))),
        "review" => Screen::Running(Box::new(running(Some(plan)))),
        "done" => Screen::Finished(Finished { matched: 142, ambiguous: 3, csv: String::new(), saved: None }),
        "failed" => Screen::Failed(overlap_core::Error::WrongCode.to_string()),
        _ => Screen::Home,
    })
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut next = None;
        if let Screen::Running(r) = &mut self.screen {
            while let Some(Ok(e)) = r.job.as_ref().map(|j| j.events.try_recv()) {
                match e {
                    Event::Code(c) => r.code = Some(c),
                    Event::Status(s) => r.status = s,
                    Event::Review(p) => r.review = Some(p),
                    Event::Done { matched, ambiguous, csv } => {
                        next = Some(Screen::Finished(Finished { matched, ambiguous, csv, saved: None }))
                    }
                    Event::Failed(m) => next = Some(Screen::Failed(m)),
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
                            Screen::Failed(m) => failed(ui, m),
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
        Setup { join, code: String::new(), file: None, fields: BTreeMap::new(), share: BTreeSet::new(), error: None }
    }

    fn mapping(&self) -> Mapping {
        Mapping {
            fields: self.fields.iter().filter_map(|(f, c)| c.map(|c| (*f, c))).collect(),
            share: self.share.iter().copied().collect(),
        }
    }
}

/// The first rows of the file, one column per field, with a MATCH tag over identifying columns
/// and a SHARE box over the rest. Shown only on this computer.
fn file_head(ui: &mut egui::Ui, table: &Table, fields: &BTreeMap<Field, Option<usize>>, share: &mut BTreeSet<usize>) {
    let matched: BTreeMap<usize, Field> = fields.iter().filter_map(|(f, c)| c.map(|c| (c, *f))).collect();
    let cell = |v: &str| -> String {
        let s: String = v.chars().take(18).collect();
        if v.chars().count() > 18 { format!("{s}…") } else { s }
    };
    egui::Frame::NONE.fill(t::SURFACE_1).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.spacing_mut().interact_size.y = 24.0;
        egui::ScrollArea::horizontal().id_salt("head").show(ui, |ui| {
            egui::Grid::new("head-grid").spacing([24.0, 6.0]).show(ui, |ui| {
                for i in 0..table.header.len() {
                    if matched.contains_key(&i) {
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
                    let c = if matched.contains_key(&i) || share.contains(&i) { t::TEXT } else { t::TEXT_2 };
                    ui.label(RichText::new(cell(h)).family(egui::FontFamily::Name("bold".into())).color(c));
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
    ui.label(text(&format!("First {} of {} rows shown.", table.rows.len().min(5), table.rows.len()), t::TEXT_3).size(11.5));
}

fn setup(ui: &mut egui::Ui, s: &mut Setup, relay: &str) -> Option<Screen> {
    t::title(ui, if s.join { "Join" } else { "Start" });
    let mut n = 0;
    let mut sec = |ui: &mut egui::Ui, title: &str| {
        n += 1;
        t::section(ui, &format!("{n}  {title}"));
    };
    if s.join {
        sec(ui, "Code from your partner");
        ui.add(
            egui::TextEdit::singleline(&mut s.code)
                .hint_text("4127-acorn-wiry")
                .font(egui::FontId::new(18.0, egui::FontFamily::Monospace))
                .desired_width(320.0)
                .margin(Margin::symmetric(12, 10)),
        );
    }
    sec(ui, "Your spreadsheet");
    ui.horizontal(|ui| {
        if t::secondary(ui, "Choose file").clicked() {
            let picked = rfd::FileDialog::new()
                .add_filter("Spreadsheets", &["csv", "xlsx", "xls", "xlsm", "xlsb", "ods", "tsv", "txt"])
                .pick_file();
            if let Some(path) = picked {
                match load::open(&path) {
                    Ok(table) => {
                        s.fields = Field::ALL.iter().map(|f| (*f, None)).collect();
                        for (f, c) in detect(&table.header) {
                            s.fields.insert(f, Some(c));
                        }
                        s.share.clear();
                        s.error = None;
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        s.file = Some((name, table));
                    }
                    Err(e) => s.error = Some(e),
                }
            }
        }
        if let Some((name, table)) = &s.file {
            ui.label(text(name, t::TEXT));
            ui.label(text(&format!("{} people · {} columns", table.rows.len(), table.header.len()), t::TEXT_3).size(12.0));
        }
    });

    let mut next = None;
    let mut new_error = None;
    if let Some((_, table)) = &s.file {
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
            t::status(ui, t::WARN, "Not enough to match on", "Add an SSN, email or phone, or last name, first name and date of birth.");
        } else {
            ui.label(text(
                &format!("Matches on {}.", keys.iter().map(|k| key_label(k)).collect::<Vec<_>>().join(" · ")),
                t::TEXT_3,
            ).size(12.0));
        }

        sec(ui, "Share for people you both have (optional)");
        ui.label(text(
            "Tick any columns to send to your partner, for the people on both lists only. MATCH columns are only used to find those people and are never sent.",
            t::TEXT_3,
        ).size(12.0));
        file_head(ui, table, &s.fields, &mut s.share);
        ui.add_space(20.0);
        let ready = !keys.is_empty() && (!s.join || !s.code.trim().is_empty());
        ui.horizontal(|ui| {
            if t::ghost(ui, "Back").clicked() {
                next = Some(Screen::Home);
            }
            if t::primary(ui, if s.join { "Connect" } else { "Get code" }, ready).clicked() {
                let mapping = s.mapping();
                match mapping.check(table) {
                    Ok(()) => {
                        let ctx = ui.ctx().clone();
                        let side = if s.join { Side::Join(s.code.clone()) } else { Side::Start };
                        let job = flow::spawn(relay.to_string(), side, table.clone(), mapping, move || ctx.request_repaint());
                        next = Some(Screen::Running(Box::new(Running {
                            job: Some(job),
                            join: s.join,
                            code: None,
                            status: "Starting".into(),
                            review: None,
                            decided: false,
                        })));
                    }
                    Err(e) => new_error = Some(e.to_string()),
                }
            }
        });
    } else {
        ui.add_space(20.0);
        if t::ghost(ui, "Back").clicked() {
            next = Some(Screen::Home);
        }
    }
    if new_error.is_some() {
        s.error = new_error;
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
    let mut next = None;
    if let Some(plan) = &r.review {
        t::title(ui, "Ready");
        t::section(ui, "What happens");
        t::plate(ui, |ui| {
            let line = |ui: &mut egui::Ui, s: &str| {
                ui.label(text(&format!("▪  {s}"), t::TEXT));
            };
            line(ui, "You both learn which people are on both lists, and nothing about anyone else.");
            line(ui, &format!(
                "People are matched on {}.",
                plan.keys.iter().map(|k| key_label(k)).collect::<Vec<_>>().join(", or else ")
            ));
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
            ui.add_space(4.0);
            ui.label(text(&format!("Your partner's list has at most {} people.", plan.their_bucket), t::TEXT_3).size(12.0));
        });
        ui.add_space(16.0);
        if !r.decided {
            ui.horizontal(|ui| {
                if t::ghost(ui, "Cancel").clicked() {
                    r.decided = true;
                    if let Some(j) = &r.job { j.decide(false) }
                }
                if t::primary(ui, "Agree", true).clicked() {
                    r.decided = true;
                    if let Some(j) = &r.job { j.decide(true) }
                }
            });
            return None;
        }
    } else if !r.join {
        t::title(ui, "Your code");
        match &r.code {
            Some(code) => {
                ui.label(text("Read this to your partner, for example over the phone.", t::TEXT_2));
                ui.add_space(4.0);
                t::plate(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(code).family(egui::FontFamily::Name("xbold".into())).size(40.0).extra_letter_spacing(2.0).color(t::TEXT));
                        ui.add_space(12.0);
                        if t::secondary(ui, "Copy").clicked() {
                            ui.ctx().copy_text(code.clone());
                        }
                    });
                });
                ui.label(text("They open Overlap, choose Join an exchange, and type it in. It works once.", t::TEXT_3).size(12.0));
            }
            None => {
                ui.label(text("Getting a code…", t::TEXT_2));
            }
        }
        ui.add_space(12.0);
    } else {
        t::title(ui, "Connecting");
    }
    t::status(ui, t::OK, "Working", &r.status);
    ui.add_space(16.0);
    if t::ghost(ui, "Cancel").clicked() {
        if let Some(j) = &r.job { j.cancel() }
        next = Some(Screen::Failed("Cancelled. Nothing was shared.".into()));
    }
    next
}

fn finished(ui: &mut egui::Ui, f: &mut Finished) -> Option<Screen> {
    t::title(ui, "Done");
    let people = if f.matched == 1 { "person is" } else { "people are" };
    ui.horizontal(|ui| {
        ui.label(RichText::new(f.matched.to_string()).family(egui::FontFamily::Name("xbold".into())).size(56.0).color(t::TEXT));
        ui.label(text(&format!("{people} on both lists."), t::TEXT_2).size(18.0));
    });
    if f.ambiguous > 0 {
        ui.label(text(
            &format!("{} more possible matches were left out because their details matched more than one person.", f.ambiguous),
            t::TEXT_3,
        ).size(12.0));
    }
    ui.add_space(16.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if t::ghost(ui, "Start over").clicked() {
            next = Some(Screen::Home);
        }
        if f.matched > 0 && t::primary(ui, "Save results", true).clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("overlap-results.csv").save_file() {
                // A byte-order mark lets Excel open the file as UTF-8.
                let bytes = [&b"\xEF\xBB\xBF"[..], f.csv.as_bytes()].concat();
                f.saved = Some(match std::fs::write(&path, bytes) {
                    Ok(()) => Ok(path.display().to_string()),
                    Err(e) => Err(format!("Couldn't save: {e}")),
                });
            }
        }
    });
    match &f.saved {
        Some(Ok(p)) => t::status(ui, t::OK, "Saved", p),
        Some(Err(e)) => t::error_banner(ui, "Not saved", e),
        None => {}
    }
    ui.add_space(12.0);
    ui.label(text(
        "The results list your own rows that matched, how they matched, and anything your partner shared. \
         Keep the file as private as your original spreadsheet.",
        t::TEXT_3,
    ).size(12.0));
    next
}

fn failed(ui: &mut egui::Ui, msg: &str) -> Option<Screen> {
    t::title(ui, "Stopped");
    t::error_banner(ui, "Exchange stopped", msg);
    ui.add_space(16.0);
    t::secondary(ui, "Start over").clicked().then_some(Screen::Home)
}
