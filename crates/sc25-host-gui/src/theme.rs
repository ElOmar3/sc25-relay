use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, Pos2, Response, Sense,
    Stroke, StrokeKind, Ui, Vec2, Visuals,
};

use crate::i18n::Language;

/// Carbon OLED background (`#08090B`).
pub const BG_CARBON: Color32 = Color32::from_rgb(0x08, 0x09, 0x0B);
/// Elevated card surface (`#101216`).
pub const CARD_BG: Color32 = Color32::from_rgb(0x10, 0x12, 0x16);
/// Subtle nested pill/field surface (`#161920`).
pub const SURFACE_SUBTLE: Color32 = Color32::from_rgb(0x16, 0x19, 0x20);
/// Hover surface for secondary controls (`#1D212B`).
pub const SURFACE_HOVER: Color32 = Color32::from_rgb(0x1D, 0x21, 0x2B);
/// Crisp 1px card & control border (`#22262E`).
pub const BORDER_CRISP: Color32 = Color32::from_rgb(0x22, 0x26, 0x2E);
/// Primary text (`#F1F3F5`).
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xF1, 0xF3, 0xF5);
/// Secondary muted text (`#9AA3B2`).
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x9A, 0xA3, 0xB2);
/// Copper primary accent (`#E08E45`).
pub const COPPER: Color32 = Color32::from_rgb(0xE0, 0x8E, 0x45);
/// Copper hover accent (`#EB9E58`).
pub const COPPER_HOVER: Color32 = Color32::from_rgb(0xEB, 0x9E, 0x58);
/// Copper pressed accent (`#C87A35`).
pub const COPPER_PRESSED: Color32 = Color32::from_rgb(0xC8, 0x7A, 0x35);
/// Active online green (`#34D399`).
pub const STATUS_GREEN: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
/// Scanning / warning amber (`#F59E0B`).
pub const STATUS_AMBER: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
/// Soft readable error red (`#F87171`).
pub const STATUS_RED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

/// Applies the Carbon OLED + Copper theme across the entire egui context.
pub fn apply_carbon_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_CARBON;
    visuals.window_fill = BG_CARBON;
    visuals.extreme_bg_color = BG_CARBON;
    visuals.faint_bg_color = CARD_BG;
    visuals.window_stroke = Stroke::new(1.0, BORDER_CRISP);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 70);
    visuals.selection.stroke = Stroke::new(1.0, COPPER);
    visuals.hyperlink_color = COPPER;

    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = CARD_BG;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_CRISP);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = SURFACE_SUBTLE;
    visuals.widgets.inactive.weak_bg_fill = SURFACE_SUBTLE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_CRISP);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, COPPER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.active.bg_fill = SURFACE_HOVER;
    visuals.widgets.active.weak_bg_fill = SURFACE_HOVER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, COPPER_HOVER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    ctx.set_theme(egui::Theme::Dark);

    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 8.0);
    style.interaction.selectable_labels = false;
    ctx.set_style_of(egui::Theme::Dark, style);
}

/// Crisp Carbon card frame (`#101216`, `1px` `#22262E` border, `12px` rounding).
pub fn card_frame() -> Frame {
    Frame::new()
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0, BORDER_CRISP))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

/// Slightly highlighted hero card frame with a subtle copper-tinted border.
pub fn hero_card_frame() -> Frame {
    Frame::new()
        .fill(CARD_BG)
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 95),
        ))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

/// Paints a small circular geometric copper emblem next to the title.
pub fn paint_brand_mark(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(7), CARD_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0, BORDER_CRISP),
        StrokeKind::Inside,
    );

    let center = rect.center();
    let r = size * 0.30;
    let mut pts = Vec::with_capacity(6);
    for i in 0..6 {
        let angle = (i as f32) * core::f32::consts::FRAC_PI_3 - core::f32::consts::FRAC_PI_6;
        pts.push(Pos2::new(
            center.x + r * angle.cos(),
            center.y + r * angle.sin(),
        ));
    }
    painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, COPPER)));
    painter.circle_filled(center, size * 0.10, COPPER_HOVER);
}

/// Paints a clean status pill with a colored indicator dot (optionally pulsing).
pub fn paint_status_badge(ui: &mut Ui, dot_color: Color32, text: &str, pulse: Option<f32>) {
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, TEXT_PRIMARY);
    let desired = Vec2::new(galley.size().x + 30.0, 26.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(13), SURFACE_SUBTLE);
    painter.rect_stroke(
        rect,
        CornerRadius::same(13),
        Stroke::new(1.0, BORDER_CRISP),
        StrokeKind::Inside,
    );

    let dot_center = Pos2::new(rect.left() + 13.0, rect.center().y);
    if let Some(phase) = pulse {
        let halo_alpha = (25.0 + 45.0 * (0.5 + 0.5 * phase.sin())) as u8;
        let halo = Color32::from_rgba_unmultiplied(
            dot_color.r(),
            dot_color.g(),
            dot_color.b(),
            halo_alpha,
        );
        painter.circle_filled(dot_center, 6.0, halo);
    }
    painter.circle_filled(dot_center, 3.6, dot_color);

    painter.galley(
        Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5),
        galley,
        TEXT_PRIMARY,
    );
}

/// Paints a discreet `ES / EN` segmented pill selector.
pub fn paint_lang_selector(ui: &mut Ui, lang: &mut Language) {
    Frame::new()
        .fill(SURFACE_SUBTLE)
        .stroke(Stroke::new(1.0, BORDER_CRISP))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (candidate, label) in [(Language::Es, "ES"), (Language::En, "EN")] {
                    let selected = *lang == candidate;
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(30.0, 22.0), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    let bg = if selected {
                        COPPER
                    } else if resp.hovered() {
                        SURFACE_HOVER
                    } else {
                        Color32::TRANSPARENT
                    };
                    let fg = if selected { BG_CARBON } else { TEXT_SECONDARY };
                    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(11.5),
                        fg,
                    );
                    if resp.clicked() {
                        *lang = candidate;
                    }
                }
            });
        });
}

/// Paints a full-width primary copper button (switches to green confirmation style when `confirmed`).
pub fn paint_copper_button(ui: &mut Ui, label: &str, confirmed: bool) -> Response {
    paint_copper_button_enabled(ui, label, confirmed, true)
}

/// Paints a full-width primary copper button with explicit `enabled` state.
pub fn paint_copper_button_enabled(
    ui: &mut Ui,
    label: &str,
    confirmed: bool,
    enabled: bool,
) -> Response {
    let width = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 42.0), sense);
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };

    let bg = if !enabled {
        SURFACE_SUBTLE
    } else if confirmed {
        STATUS_GREEN
    } else if resp.is_pointer_button_down_on() {
        COPPER_PRESSED
    } else if resp.hovered() {
        COPPER_HOVER
    } else {
        COPPER
    };
    let fg = if enabled { BG_CARBON } else { TEXT_SECONDARY };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    if !enabled {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, BORDER_CRISP),
            StrokeKind::Inside,
        );
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(14.5),
        fg,
    );

    resp
}

/// Paints a compact copper action button (e.g. "Aplicar" / "Apply").
pub fn paint_compact_copper_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let font = FontId::proportional(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, BG_CARBON);
    let desired = Vec2::new((galley.size().x + 24.0).max(74.0), 30.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };

    let bg = if !enabled {
        SURFACE_SUBTLE
    } else if resp.is_pointer_button_down_on() {
        COPPER_PRESSED
    } else if resp.hovered() {
        COPPER_HOVER
    } else {
        COPPER
    };
    let fg = if enabled { BG_CARBON } else { TEXT_SECONDARY };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), bg);
    if !enabled {
        painter.rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, BORDER_CRISP),
            StrokeKind::Inside,
        );
    }
    painter.galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );

    resp
}

/// Paints a crisp secondary button with Carbon fill and 1px border.
pub fn paint_secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let font = FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, TEXT_PRIMARY);
    let desired = Vec2::new((galley.size().x + 28.0).max(128.0), 34.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };

    let bg = if !enabled {
        CARD_BG
    } else if resp.is_pointer_button_down_on() {
        SURFACE_SUBTLE
    } else if resp.hovered() {
        SURFACE_HOVER
    } else {
        SURFACE_SUBTLE
    };
    let border = if enabled && resp.hovered() {
        Color32::from_rgb(0x34, 0x3A, 0x46)
    } else {
        BORDER_CRISP
    };
    let fg = if enabled {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(9), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );

    resp
}

/// Paints a modern pill toggle switch (`on` = copper, `off` = dark carbon).
/// Returns `true` when toggled by the user.
pub fn paint_toggle_switch(ui: &mut Ui, on: &mut bool) -> bool {
    let desired = Vec2::new(44.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    let mut toggled = false;
    if resp.clicked() {
        *on = !*on;
        toggled = true;
    }

    let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track_bg = if *on {
        if resp.hovered() {
            COPPER_HOVER
        } else {
            COPPER
        }
    } else if resp.hovered() {
        SURFACE_HOVER
    } else {
        SURFACE_SUBTLE
    };
    let track_stroke = if *on {
        Stroke::new(1.0, COPPER_HOVER)
    } else {
        Stroke::new(1.0, BORDER_CRISP)
    };

    let painter = ui.painter();
    let radius = rect.height() * 0.5;
    painter.rect_filled(rect, CornerRadius::same(radius as u8), track_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        track_stroke,
        StrokeKind::Inside,
    );

    let thumb_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
    let thumb_center = Pos2::new(thumb_x, rect.center().y);
    let thumb_color = if *on { BG_CARBON } else { TEXT_PRIMARY };
    painter.circle_filled(thumb_center, radius - 3.5, thumb_color);

    toggled
}

/// Paints a compact metadata badge pill (password status, version, visibility).
pub fn paint_badge_pill(
    ui: &mut Ui,
    bg: Color32,
    border: Color32,
    text_color: Color32,
    label: &str,
) {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let desired = Vec2::new(galley.size().x + 16.0, 22.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    painter.galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_color,
    );
}

/// Paints a numbered circular step indicator (`1`, `2`) in copper tint.
pub fn paint_step_number(ui: &mut Ui, num: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
    let painter = ui.painter();
    let bg = Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 32);
    let border = Color32::from_rgba_unmultiplied(0xE0, 0x8E, 0x45, 110);
    painter.circle_filled(rect.center(), 11.5, bg);
    painter.circle_stroke(rect.center(), 11.5, Stroke::new(1.0, border));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        num,
        FontId::proportional(12.0),
        COPPER_HOVER,
    );
}
