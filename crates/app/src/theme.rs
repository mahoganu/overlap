//! INDUSTRIAL, hyperborea's design system: black ground, white type, JetBrains Mono, square
//! edges, 2px outlines, buttons that invert. Blue is only for hover and selection bars; status
//! colours only for lamps and banners. Values are the tokens in hyperborea's DESIGN.md §4.4.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response, RichText, Sense,
    Shadow, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
pub const SURFACE_1: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
pub const SURFACE_2: Color32 = Color32::from_rgb(0x1F, 0x1F, 0x1F);
pub const LINE: Color32 = Color32::from_rgb(0x2B, 0x2B, 0x2B);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(0x5C, 0x5C, 0x5C);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x8C, 0x8C, 0x8C);
pub const TEXT_3: Color32 = LINE_STRONG;
pub const TEXT_2: Color32 = Color32::from_rgb(0xC8, 0xC8, 0xC8);
pub const TEXT: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const SEL: Color32 = Color32::from_rgb(0x2F, 0x5F, 0xD9);
pub const OK: Color32 = Color32::from_rgb(0x46, 0xB9, 0x6E);
pub const WARN: Color32 = Color32::from_rgb(0xEB, 0xC0, 0x3F);
pub const ERR: Color32 = Color32::from_rgb(0xE5, 0x48, 0x4D);
pub const ERR_BG: Color32 = Color32::from_rgb(0x2E, 0x05, 0x07);
pub const ERR_TEXT: Color32 = Color32::from_rgb(0xFF, 0xBE, 0xBA);

/// The reading width (§6.3 --w-read).
pub const READ_WIDTH: f32 = 760.0;

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn xbold() -> FontFamily {
    FontFamily::Name("xbold".into())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut fonts, "jbm-400", include_bytes!("../assets/JetBrainsMono-Regular.ttf"));
    add(&mut fonts, "jbm-700", include_bytes!("../assets/JetBrainsMono-Bold.ttf"));
    add(&mut fonts, "jbm-800", include_bytes!("../assets/JetBrainsMono-ExtraBold.ttf"));
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().insert(0, "jbm-400".into());
    }
    let fallback: Vec<String> = fonts.families[&FontFamily::Proportional][1..].to_vec();
    fonts.families.insert(bold(), [vec!["jbm-700".to_string()], fallback.clone()].concat());
    fonts.families.insert(xbold(), [vec!["jbm-800".to_string()], fallback].concat());
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(32.0, xbold())),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(12.0, bold())),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(15.0, FontFamily::Monospace)),
        ]
        .into();
        let sp = &mut s.spacing;
        sp.item_spacing = Vec2::new(12.0, 10.0);
        sp.button_padding = Vec2::new(16.0, 10.0);
        sp.interact_size = Vec2::new(44.0, 44.0);
        sp.icon_width = 20.0;
        sp.icon_width_inner = 10.0;
        sp.icon_spacing = 10.0;
        sp.combo_width = 260.0;
        sp.menu_margin = Margin::same(6);

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.panel_fill = BG;
        v.window_fill = SURFACE_2;
        v.window_stroke = Stroke::new(2.0, LINE_STRONG);
        v.window_corner_radius = CornerRadius::ZERO;
        v.menu_corner_radius = CornerRadius::ZERO;
        v.window_shadow = Shadow::NONE;
        v.popup_shadow = Shadow::NONE;
        v.faint_bg_color = SURFACE_1;
        v.extreme_bg_color = BG;
        v.text_edit_bg_color = Some(BG);
        v.hyperlink_color = TEXT_2;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERR;
        v.selection.bg_fill = SEL;
        v.selection.stroke = Stroke::new(2.0, TEXT);
        v.text_cursor.stroke = Stroke::new(2.0, TEXT);
        v.collapsing_header_frame = false;
        let w = &mut v.widgets;
        let base = |fill: Color32, stroke: Stroke, fg: Color32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: stroke,
            corner_radius: CornerRadius::ZERO,
            fg_stroke: Stroke::new(1.5, fg),
            expansion: 0.0,
        };
        w.noninteractive = base(BG, Stroke::new(1.0, LINE), TEXT);
        // Secondary at rest: 2px outline; hover and press invert to white.
        w.inactive = base(BG, Stroke::new(2.0, LINE_STRONG), TEXT);
        w.hovered = base(TEXT, Stroke::new(2.0, TEXT), BG);
        w.active = base(TEXT, Stroke::new(2.0, TEXT), BG);
        w.open = base(SURFACE_2, Stroke::new(2.0, TEXT), TEXT);
    });
}

/// `--t-label`: bold, small, uppercase, widely tracked.
pub fn label(s: &str) -> RichText {
    RichText::new(s.to_uppercase()).family(bold()).size(11.5).extra_letter_spacing(2.4)
}

/// Body text in a given colour.
pub fn text(s: &str, c: Color32) -> RichText {
    RichText::new(s).color(c)
}

/// The page title (`d1`) with its 2px rule.
pub fn title(ui: &mut Ui, s: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(s.to_uppercase()).family(xbold()).size(34.0).extra_letter_spacing(4.0).color(TEXT));
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.left()..=r.right(), r.top(), Stroke::new(2.0, TEXT));
    ui.add_space(14.0);
}

/// A section label with a hairline filling the rest of the row (§11.5).
pub fn section(ui: &mut Ui, s: &str) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(label(s).color(TEXT_3));
        let r = ui.available_rect_before_wrap();
        let y = r.center().y;
        ui.painter().hline(r.left()..=r.right(), y, Stroke::new(1.0, LINE));
        ui.allocate_space(Vec2::new(r.width(), 1.0));
    });
}

/// The one main action on a screen: white fill, black label; inverts on hover (§11.3).
pub fn primary(ui: &mut Ui, s: &str, enabled: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(s.to_uppercase(), FontId::new(12.5, bold()), TEXT);
    let size = Vec2::new(galley.size().x + 16.0 * 2.0 + 2.4 * s.len() as f32, 44.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let (fill, fg, outline) = if !enabled {
        (BG, TEXT_DISABLED, Stroke::new(2.0, LINE))
    } else if resp.hovered() || resp.is_pointer_button_down_on() || resp.has_focus() {
        (BG, TEXT, Stroke::new(2.0, TEXT))
    } else {
        (TEXT, BG, Stroke::NONE)
    };
    let down = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
    let p = ui.painter();
    p.rect(rect, CornerRadius::ZERO, fill, outline, StrokeKind::Inside);
    let t = label(s).size(12.5).color(fg);
    let wt = egui::WidgetText::from(t).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Button);
    let pos = rect.center() - wt.size() / 2.0 + Vec2::new(0.0, down);
    ui.painter().galley(pos, wt, fg);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(4.0), CornerRadius::ZERO, Stroke::new(2.0, TEXT), StrokeKind::Outside);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, s));
    resp.on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default })
}

/// Secondary button: 2px outline, inverts on hover.
pub fn secondary(ui: &mut Ui, s: &str) -> Response {
    ui.add(egui::Button::new(label(s).size(12.0)).min_size(Vec2::new(0.0, 44.0)))
}

/// Ghost button: no outline, `--text-2`; inverts on hover (the label takes the widget colour).
pub fn ghost(ui: &mut Ui, s: &str) -> Response {
    ui.scope(|ui| {
        ui.visuals_mut().widgets.inactive.fg_stroke.color = TEXT_2;
        ui.add(egui::Button::new(label(s).size(12.0)).frame_when_inactive(false).min_size(Vec2::new(0.0, 44.0)))
    })
    .inner
}

/// A landing row: name on the left, route on the right, a hairline below, and a blue bar on the
/// left edge (2px on hover, 6px pressed). The whole row is the target (§11.22).
pub fn row(ui: &mut Ui, name: &str, route: &str) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 64.0), Sense::click());
    let p = ui.painter();
    p.hline(rect.left()..=rect.right(), rect.bottom(), Stroke::new(1.0, LINE));
    let bar = if resp.is_pointer_button_down_on() { 6.0 } else if resp.hovered() || resp.has_focus() { 2.0 } else { 0.0 };
    if bar > 0.0 {
        p.rect_filled(egui::Rect::from_min_size(rect.min, Vec2::new(bar, rect.height())), CornerRadius::ZERO, SEL);
    }
    let name_g = egui::WidgetText::from(RichText::new(name.to_uppercase()).family(bold()).size(15.0).extra_letter_spacing(1.2).color(TEXT))
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Body);
    let route_c = if resp.hovered() { TEXT } else { TEXT_3 };
    let route_g = egui::WidgetText::from(RichText::new(route).size(12.0).color(route_c))
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Small);
    let p = ui.painter();
    p.galley(egui::pos2(rect.left() + 16.0, rect.center().y - name_g.size().y / 2.0), name_g, TEXT);
    p.galley(egui::pos2(rect.right() - 4.0 - route_g.size().x, rect.center().y - route_g.size().y / 2.0), route_g, route_c);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A status lamp (10px square) and its word (§11.11). It blinks only while work is under way.
pub fn status(ui: &mut Ui, colour: Color32, word: &str, detail: &str, blink: bool) {
    ui.horizontal_wrapped(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
        let on = !blink || (ui.input(|i| i.time) % 2.0) < 1.4;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, if on { colour } else { colour.gamma_multiply(0.2) });
        if blink {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        ui.label(label(word).color(TEXT));
        if !detail.is_empty() {
            ui.label(text(detail, TEXT_2).size(13.0));
        }
    });
}

/// An error banner: red ground, 6px red bar, label and message (§4.6).
pub fn error_banner(ui: &mut Ui, word: &str, msg: &str) {
    egui::Frame::NONE.fill(ERR_BG).inner_margin(Margin { left: 18, right: 16, top: 12, bottom: 12 }).show(ui, |ui| {
        let r = ui.max_rect();
        ui.painter().rect_filled(
            egui::Rect::from_min_size(egui::pos2(r.left() - 18.0, r.top() - 12.0), Vec2::new(6.0, r.height() + 24.0)),
            CornerRadius::ZERO,
            ERR,
        );
        ui.set_width(ui.available_width());
        ui.label(label(word).color(ERR_TEXT));
        ui.label(text(msg, TEXT));
    });
}

/// A `--surface-1` plate.
pub fn plate(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE.fill(SURFACE_1).inner_margin(Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}
