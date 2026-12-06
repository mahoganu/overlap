//! The window: Start or Join, pick a spreadsheet, confirm the columns, read or type a code,
//! agree, save the results.

use crate::flow::{self, Event, Job, Side};
use crate::load;
use eframe::egui::{self, Color32, RichText};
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
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Overlap")
            .with_inner_size([760.0, 720.0])
            .with_min_inner_size([560.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Overlap",
        opts,
        Box::new(|cc| {
            cc.egui_ctx.all_styles_mut(|s| {
                for (ts, font) in s.text_styles.iter_mut() {
                    font.size = match ts {
                        egui::TextStyle::Heading => 26.0,
                        egui::TextStyle::Small => 13.5,
                        _ => 16.5,
                    };
                }
                s.spacing.item_spacing = egui::vec2(10.0, 10.0);
                s.spacing.button_padding = egui::vec2(14.0, 8.0);
            });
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
    job: Job,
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
    saved: Option<String>,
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
        App { screen: Screen::Home, relay: std::env::var("OVERLAP_RELAY").unwrap_or_else(|_| DEFAULT_RELAY.into()) }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut next = None;
        if let Screen::Running(r) = &mut self.screen {
            while let Ok(e) = r.job.events.try_recv() {
                match e {
                    Event::Code(c) => r.code = Some(c),
                    Event::Status(s) => r.status = s,
                    Event::Review(p) => r.review = Some(p),
                    Event::Done { matched, ambiguous, csv } => next = Some(Screen::Finished(Finished { matched, ambiguous, csv, saved: None })),
                    Event::Failed(m) => next = Some(Screen::Failed(m)),
                }
            }
        }
        if let Some(n) = next.take() {
            self.screen = n;
        }
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(680.0);
                next = match &mut self.screen {
                    Screen::Home => home(ui, &mut self.relay),
                    Screen::Setup(s) => setup(ui, s, &self.relay),
                    Screen::Running(r) => running(ui, r),
                    Screen::Finished(f) => finished(ui, f),
                    Screen::Failed(m) => failed(ui, m),
                };
            });
        });
        if let Some(n) = next {
            self.screen = n;
        }
    }
}

fn big_button(ui: &mut egui::Ui, title: &str, sub: &str) -> bool {
    let text = format!("{title}\n{sub}");
    ui.add_sized([320.0, 84.0], egui::Button::new(RichText::new(text).size(17.0))).clicked()
}

fn home(ui: &mut egui::Ui, relay: &mut String) -> Option<Screen> {
    ui.add_space(12.0);
    ui.heading("Overlap");
    ui.label(
        "Find the people you and another organization both serve, and share details about only \
         those people. Nothing about anyone else leaves your computer.",
    );
    ui.add_space(16.0);
    let mut next = None;
    ui.horizontal_wrapped(|ui| {
        if big_button(ui, "Start an exchange", "Get a code to give your partner") {
            next = Some(Screen::Setup(Box::new(Setup::new(false))));
        }
        if big_button(ui, "Join an exchange", "Type the code your partner gave you") {
            next = Some(Screen::Setup(Box::new(Setup::new(true))));
        }
    });
    ui.add_space(24.0);
    egui::CollapsingHeader::new(RichText::new("Connection settings").small()).show(ui, |ui| {
        ui.label(RichText::new("Relay address. Both of you must use the same one. It only passes along scrambled messages.").small());
        ui.text_edit_singleline(relay);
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

fn step(ui: &mut egui::Ui, n: usize, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(format!("{n}. {text}")).strong());
}

fn example(table: &Table, col: usize) -> String {
    let v = table.rows.iter().map(|r| r[col].trim()).find(|v| !v.is_empty()).unwrap_or("");
    let short: String = v.chars().take(24).collect();
    if short.is_empty() { String::new() } else { format!("e.g. {short}") }
}

fn setup(ui: &mut egui::Ui, s: &mut Setup, relay: &str) -> Option<Screen> {
    ui.add_space(12.0);
    ui.heading(if s.join { "Join an exchange" } else { "Start an exchange" });
    let mut n = 0;
    let mut step_n = || {
        n += 1;
        n
    };
    if s.join {
        step(ui, step_n(), "Type the code your partner read to you");
        ui.add(egui::TextEdit::singleline(&mut s.code).hint_text("for example 4127-acorn-wiry").desired_width(320.0));
    }
    step(ui, step_n(), "Choose your spreadsheet");
    ui.horizontal(|ui| {
        if ui.button("Choose file…").clicked() {
            let picked = rfd::FileDialog::new()
                .add_filter("Spreadsheets", &["csv", "xlsx", "xls", "xlsm", "xlsb", "ods", "tsv", "txt"])
                .pick_file();
            if let Some(path) = picked {
                match load::open(&path) {
                    Ok(t) => {
                        s.fields = Field::ALL.iter().map(|f| (*f, None)).collect();
                        for (f, c) in detect(&t.header) {
                            s.fields.insert(f, Some(c));
                        }
                        s.share.clear();
                        s.error = None;
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        s.file = Some((name, t));
                    }
                    Err(e) => s.error = Some(e),
                }
            }
        }
        if let Some((name, t)) = &s.file {
            ui.label(format!("{name}: {} people, {} columns", t.rows.len(), t.header.len()));
        }
    });

    let mut next = None;
    if let Some((_, table)) = &s.file {
        step(ui, step_n(), "Check which columns identify people");
        egui::Grid::new("fields").num_columns(3).spacing([16.0, 8.0]).show(ui, |ui| {
            for f in Field::ALL {
                ui.label(f.label());
                let current = s.fields.get(&f).copied().flatten();
                let shown = current.map_or("Not in my file".to_string(), |c| table.header[c].clone());
                let mut chosen = current;
                egui::ComboBox::from_id_salt(f.label()).selected_text(shown).width(220.0).show_ui(ui, |ui| {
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
                ui.label(RichText::new(chosen.map(|c| example(table, c)).unwrap_or_default()).small().weak());
                ui.end_row();
            }
        });
        let have: BTreeSet<Field> = s.fields.iter().filter(|(_, c)| c.is_some()).map(|(f, _)| *f).collect();
        let keys = keys_for(&have);
        if keys.is_empty() {
            ui.colored_label(
                Color32::from_rgb(200, 60, 60),
                "Not enough to match on. You need at least an SSN, an email or a phone number, or a \
                 last name, first name and date of birth.",
            );
        } else {
            ui.label(RichText::new(format!("You can match on: {}.", keys.iter().map(|k| key_label(k)).collect::<Vec<_>>().join("; "))).small());
        }

        step(ui, step_n(), "Share anything else for the people you both have? (optional)");
        ui.label(RichText::new("Nothing is ever shared about anyone who isn't on both lists. Your partner will see what you choose before agreeing.").small());
        let used: BTreeSet<usize> = s.fields.values().flatten().copied().collect();
        ui.horizontal_wrapped(|ui| {
            for (i, h) in table.header.iter().enumerate().filter(|(i, _)| !used.contains(i)) {
                let mut on = s.share.contains(&i);
                if ui.checkbox(&mut on, h).changed() {
                    if on {
                        s.share.insert(i);
                    } else {
                        s.share.remove(&i);
                    }
                }
            }
        });

        ui.add_space(12.0);
        let ready = !keys.is_empty() && (!s.join || !s.code.trim().is_empty());
        let label = if s.join { "Connect" } else { "Get a code" };
        if ui.add_enabled(ready, egui::Button::new(RichText::new(label).size(18.0).strong())).clicked() {
            let mapping = s.mapping();
            match mapping.check(table) {
                Ok(()) => {
                    let ctx = ui.ctx().clone();
                    let side = if s.join { Side::Join(s.code.clone()) } else { Side::Start };
                    let job = flow::spawn(relay.to_string(), side, table.clone(), mapping, move || ctx.request_repaint());
                    next = Some(Screen::Running(Box::new(Running {
                        job,
                        join: s.join,
                        code: None,
                        status: "Starting".into(),
                        review: None,
                        decided: false,
                    })));
                }
                Err(e) => s.error = Some(e.to_string()),
            }
        }
    }
    if let Some(e) = &s.error {
        ui.colored_label(Color32::from_rgb(200, 60, 60), e);
    }
    ui.add_space(8.0);
    if ui.link("← Back").clicked() {
        next = Some(Screen::Home);
    }
    next
}

fn list(items: &[String]) -> String {
    items.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(", ")
}

fn running(ui: &mut egui::Ui, r: &mut Running) -> Option<Screen> {
    ui.add_space(12.0);
    let mut next = None;
    if let Some(plan) = &r.review {
        ui.heading("Ready to find matches");
        ui.label("Here's exactly what will happen:");
        egui::Frame::group(ui.style()).inner_margin(14.0).show(ui, |ui| {
            ui.label("• You'll both learn which people are on both lists, and nothing about anyone else.");
            ui.label(format!(
                "• People are matched on {}.",
                plan.keys.iter().map(|k| key_label(k)).collect::<Vec<_>>().join(", or else ")
            ));
            if plan.their_share.is_empty() {
                ui.label("• You won't receive any other details.");
            } else {
                ui.label(format!("• You'll receive {} for those people.", list(&plan.their_share)));
            }
            if plan.my_share.is_empty() {
                ui.label("• Your partner won't receive any other details from your file.");
            } else {
                ui.label(format!("• Your partner will receive {} for those people.", list(&plan.my_share)));
            }
            ui.label(RichText::new(format!("Your partner's list has at most {} people.", plan.their_bucket)).small().weak());
        });
        ui.add_space(8.0);
        if !r.decided {
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Agree and find matches").size(18.0).strong()).clicked() {
                    r.decided = true;
                    r.job.decide(true);
                }
                if ui.button("Cancel").clicked() {
                    r.decided = true;
                    r.job.decide(false);
                }
            });
            return None;
        }
    } else if !r.join {
        ui.heading("Your code");
        match &r.code {
            Some(code) => {
                ui.label("Read this code to your partner, for example over the phone:");
                egui::Frame::group(ui.style()).inner_margin(16.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(code).monospace().size(34.0).strong());
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(code.clone());
                        }
                    });
                });
                ui.label(RichText::new("They open Overlap, choose Join an exchange, and type it in. It works once.").small());
            }
            None => {
                ui.label("Getting a code…");
            }
        }
    } else {
        ui.heading("Connecting");
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(&r.status);
    });
    ui.add_space(8.0);
    if ui.button("Cancel").clicked() {
        r.job.cancel();
        next = Some(Screen::Failed("Cancelled. Nothing was shared.".into()));
    }
    next
}

fn finished(ui: &mut egui::Ui, f: &mut Finished) -> Option<Screen> {
    ui.add_space(12.0);
    ui.heading("Done");
    let people = if f.matched == 1 { "1 person is".to_string() } else { format!("{} people are", f.matched) };
    ui.label(RichText::new(format!("{people} on both lists.")).size(22.0).strong());
    if f.ambiguous > 0 {
        ui.label(format!(
            "{} more possible matches were left out because their details matched more than one person.",
            f.ambiguous
        ));
    }
    if f.matched > 0 && ui.button(RichText::new("Save results…").size(18.0).strong()).clicked() {
        if let Some(path) = rfd::FileDialog::new().add_filter("CSV", &["csv"]).set_file_name("overlap-results.csv").save_file() {
            // A byte-order mark lets Excel open the file as UTF-8.
            let bytes = [&b"\xEF\xBB\xBF"[..], f.csv.as_bytes()].concat();
            f.saved = Some(match std::fs::write(&path, bytes) {
                Ok(()) => format!("Saved to {}", path.display()),
                Err(e) => format!("Couldn't save: {e}"),
            });
        }
    }
    if let Some(s) = &f.saved {
        ui.label(s);
    }
    ui.label(
        RichText::new(
            "The results list your own rows that matched, how they matched, and anything your partner \
             shared. Keep the file as private as your original spreadsheet.",
        )
        .small(),
    );
    ui.add_space(12.0);
    ui.button("Start over").clicked().then_some(Screen::Home)
}

fn failed(ui: &mut egui::Ui, msg: &str) -> Option<Screen> {
    ui.add_space(12.0);
    ui.heading("Stopped");
    ui.label(msg);
    ui.add_space(12.0);
    ui.button("Start over").clicked().then_some(Screen::Home)
}
