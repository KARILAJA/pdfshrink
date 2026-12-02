use eframe::egui::{self, Color32, CornerRadius, Stroke};

/// Color tokens matching the PdfShrink Light/Dark UI design specification.
#[derive(Clone, Copy)]
pub struct Palette {
    pub primary: Color32,
    pub on_primary: Color32,

    pub error: Color32,
    pub on_error: Color32,
    pub error_container: Color32,
    pub on_error_container: Color32,

    pub warning: Color32,
    pub warning_container: Color32,
    pub on_warning_container: Color32,

    pub success_container: Color32,
    pub on_success_container: Color32,

    pub surface: Color32,
    pub surface_container_lowest: Color32,
    pub surface_container_low: Color32,
    pub surface_container: Color32,
    pub surface_container_high: Color32,
    pub surface_variant: Color32,

    pub on_surface: Color32,
    pub on_surface_variant: Color32,
    pub outline: Color32,
    pub outline_variant: Color32,
}

impl Palette {
    pub const LIGHT: Self = Self {
        primary: Color32::from_rgb(0xC8, 0x1E, 0x1E),
        on_primary: Color32::WHITE,

        error: Color32::from_rgb(0x99, 0x1B, 0x1B),
        on_error: Color32::WHITE,
        error_container: Color32::from_rgb(0xFE, 0xE2, 0xE2),
        on_error_container: Color32::from_rgb(0x7F, 0x1D, 0x1D),

        warning: Color32::from_rgb(0x92, 0x40, 0x0E),
        warning_container: Color32::from_rgb(0xFE, 0xF3, 0xC7),
        on_warning_container: Color32::from_rgb(0x78, 0x35, 0x0F),

        success_container: Color32::from_rgb(0xFE, 0xE2, 0xE2),
        on_success_container: Color32::from_rgb(0x99, 0x1B, 0x1B),

        surface: Color32::from_rgb(0xFA, 0xFA, 0xF8),
        surface_container_lowest: Color32::WHITE,
        surface_container_low: Color32::from_rgb(0xF5, 0xF5, 0xF4),
        surface_container: Color32::from_rgb(0xEE, 0xEE, 0xEC),
        surface_container_high: Color32::from_rgb(0xE7, 0xE5, 0xE4),
        surface_variant: Color32::from_rgb(0xFC, 0xE8, 0xE8),

        on_surface: Color32::from_rgb(0x1C, 0x19, 0x17),
        on_surface_variant: Color32::from_rgb(0x57, 0x53, 0x4E),
        outline: Color32::from_rgb(0x78, 0x71, 0x6C),
        outline_variant: Color32::from_rgb(0xD6, 0xD3, 0xD1),
    };

    pub const DARK: Self = Self {
        primary: Color32::from_rgb(0xEF, 0x44, 0x44),
        on_primary: Color32::WHITE,

        error: Color32::from_rgb(0xFC, 0xA5, 0xA5),
        on_error: Color32::from_rgb(0x45, 0x0A, 0x0A),
        error_container: Color32::from_rgb(0x7F, 0x1D, 0x1D),
        on_error_container: Color32::from_rgb(0xFE, 0xE2, 0xE2),

        warning: Color32::from_rgb(0x92, 0x40, 0x0E),
        warning_container: Color32::from_rgb(0xFE, 0xF3, 0xC7),
        on_warning_container: Color32::from_rgb(0x78, 0x35, 0x0F),

        success_container: Color32::from_rgb(0x3F, 0x1A, 0x1A),
        on_success_container: Color32::from_rgb(0xFC, 0xA5, 0xA5),

        surface: Color32::from_rgb(0x14, 0x12, 0x12),
        surface_container_lowest: Color32::from_rgb(0x0E, 0x0C, 0x0C),
        surface_container_low: Color32::from_rgb(0x1C, 0x19, 0x19),
        surface_container: Color32::from_rgb(0x21, 0x1E, 0x1E),
        surface_container_high: Color32::from_rgb(0x2C, 0x28, 0x28),
        surface_variant: Color32::from_rgb(0x3B, 0x1D, 0x1D),

        on_surface: Color32::from_rgb(0xE7, 0xE5, 0xE4),
        on_surface_variant: Color32::from_rgb(0xC7, 0xC2, 0xC0),
        outline: Color32::from_rgb(0x96, 0x8F, 0x8D),
        outline_variant: Color32::from_rgb(0x44, 0x40, 0x3C),
    };

    pub fn for_mode(dark_mode: bool) -> Self {
        if dark_mode { Self::DARK } else { Self::LIGHT }
    }
}

pub fn apply_theme(ctx: &egui::Context, dark_mode: bool) {
    let p = Palette::for_mode(dark_mode);
    let theme = if dark_mode {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);

    let mut visuals = if dark_mode {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.dark_mode = dark_mode;
    visuals.panel_fill = p.surface;
    visuals.window_fill = if dark_mode {
        p.surface_container_low
    } else {
        p.surface_container_lowest
    };
    visuals.window_stroke = Stroke::new(1.0, p.outline_variant);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.faint_bg_color = p.surface_container_low;
    visuals.extreme_bg_color = p.surface_container;
    visuals.warn_fg_color = p.warning;
    visuals.error_fg_color = p.error;
    visuals.slider_trailing_fill = true;
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);

    visuals.selection.bg_fill = p.primary;
    visuals.selection.stroke = Stroke::new(1.0, p.on_primary);

    visuals.widgets.noninteractive.bg_fill = p.surface_container_lowest;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_container_low;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.outline_variant);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.on_surface);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = if dark_mode {
        p.surface_container
    } else {
        p.surface_container_lowest
    };
    visuals.widgets.inactive.weak_bg_fill = p.surface_container;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.outline_variant);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.on_surface);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.bg_fill = if dark_mode {
        p.surface_container_high
    } else {
        p.surface_container_low
    };
    visuals.widgets.hovered.weak_bg_fill = p.surface_container_high;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.outline);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.on_surface);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = p.surface_variant;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.on_surface);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    let mut style = (*ctx.style_of(theme)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.slider_width = 240.0;
    ctx.set_style_of(theme, style);
}

pub fn primary_button(label: &str, p: Palette) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(p.on_primary).strong())
        .fill(p.primary)
        .stroke(Stroke::new(1.0, p.primary))
        .corner_radius(CornerRadius::same(4))
}

pub fn secondary_button(label: &str, p: Palette, dark_mode: bool) -> egui::Button<'_> {
    let fill = if dark_mode {
        p.surface_container
    } else {
        p.surface_container_lowest
    };
    egui::Button::new(egui::RichText::new(label).color(p.on_surface))
        .fill(fill)
        .stroke(Stroke::new(1.0, p.outline_variant))
        .corner_radius(CornerRadius::same(4))
}

pub fn danger_button(label: &str, p: Palette) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(p.on_error).strong())
        .fill(p.error)
        .stroke(Stroke::new(1.0, p.error))
        .corner_radius(CornerRadius::same(4))
}

pub fn card_frame(p: Palette, dark_mode: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(if dark_mode {
            p.surface_container_low
        } else {
            p.surface_container_lowest
        })
        .stroke(Stroke::new(1.0, p.outline_variant))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::same(16))
}

pub fn pill_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32, border: Option<Color32>) {
    let frame = egui::Frame::new()
        .fill(bg)
        .stroke(border.map(|c| Stroke::new(1.0, c)).unwrap_or(Stroke::NONE))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 2));
    frame.show(ui, |ui| {
        ui.label(egui::RichText::new(text).color(fg).size(11.0).monospace());
    });
}

pub fn warning_alert(ui: &mut egui::Ui, text: &str, p: Palette) {
    egui::Frame::new()
        .fill(p.warning_container)
        .stroke(Stroke::new(1.0, p.outline_variant))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("!").color(p.warning).strong().size(12.0));
                ui.label(
                    egui::RichText::new(text)
                        .color(p.on_warning_container)
                        .size(12.0),
                );
            });
        });
}

pub fn draw_dashed_rect(painter: &egui::Painter, rect: egui::Rect, stroke: Stroke, radius: f32) {
    let dash = 6.0;
    let gap = 4.0;
    let r = rect.shrink(1.0);
    // Top, bottom, left, right dashed edges around rounded rect.
    let edges = [
        (egui::pos2(r.left() + radius, r.top()), egui::pos2(r.right() - radius, r.top())),
        (egui::pos2(r.left() + radius, r.bottom()), egui::pos2(r.right() - radius, r.bottom())),
        (egui::pos2(r.left(), r.top() + radius), egui::pos2(r.left(), r.bottom() - radius)),
        (egui::pos2(r.right(), r.top() + radius), egui::pos2(r.right(), r.bottom() - radius)),
    ];
    for (a, b) in edges {
        painter.add(egui::Shape::dashed_line(&[a, b], stroke, dash, gap));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Sun,
    Moon,
    Trash,
}

/// Renders a crisp 28x28 vector icon button (without relying on external icon fonts).
pub fn icon_button(
    ui: &mut egui::Ui,
    kind: IconKind,
    p: Palette,
    dark_mode: bool,
    borderless: bool,
) -> egui::Response {
    let size = egui::vec2(28.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let enabled = ui.is_enabled();
    let base_bg = if borderless {
        Color32::TRANSPARENT
    } else if dark_mode {
        p.surface_container
    } else {
        p.surface_container_lowest
    };
    let hover_bg = if dark_mode {
        p.surface_container_high
    } else {
        p.surface_container_low
    };
    let bg = if enabled && resp.hovered() {
        hover_bg
    } else {
        base_bg
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    }
    if !borderless {
        let border_color = if enabled && resp.hovered() {
            p.outline
        } else {
            p.outline_variant
        };
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, border_color),
            egui::StrokeKind::Inside,
        );
    }

    let fg = if !enabled {
        p.on_surface_variant.gamma_multiply(0.45)
    } else if kind == IconKind::Trash && resp.hovered() {
        p.error
    } else {
        p.on_surface_variant
    };

    let c = rect.center();
    let painter = ui.painter();
    match kind {
        IconKind::Sun => {
            let stroke = Stroke::new(1.5, fg);
            painter.circle_stroke(c, 3.2, stroke);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let dir = egui::vec2(angle.cos(), angle.sin());
                painter.line_segment([c + dir * 5.0, c + dir * 7.0], stroke);
            }
        }
        IconKind::Moon => {
            let cutout_bg = if bg == Color32::TRANSPARENT {
                p.surface
            } else {
                bg
            };
            painter.circle_filled(c, 6.2, fg);
            painter.circle_filled(c + egui::vec2(3.0, -2.4), 5.0, cutout_bg);
        }
        IconKind::Trash => {
            let stroke = Stroke::new(1.4, fg);
            // Handle
            painter.line_segment(
                [
                    egui::pos2(c.x - 2.0, c.y - 5.6),
                    egui::pos2(c.x + 2.0, c.y - 5.6),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x - 2.0, c.y - 5.6),
                    egui::pos2(c.x - 2.0, c.y - 3.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + 2.0, c.y - 5.6),
                    egui::pos2(c.x + 2.0, c.y - 3.8),
                ],
                stroke,
            );
            // Lid
            painter.line_segment(
                [
                    egui::pos2(c.x - 5.6, c.y - 3.8),
                    egui::pos2(c.x + 5.6, c.y - 3.8),
                ],
                stroke,
            );
            // Bin body
            let body = egui::Rect::from_min_max(
                egui::pos2(c.x - 4.2, c.y - 3.6),
                egui::pos2(c.x + 4.2, c.y + 6.0),
            );
            painter.rect_stroke(body, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
            // Inner ribs
            painter.line_segment(
                [
                    egui::pos2(c.x - 1.5, c.y - 1.2),
                    egui::pos2(c.x - 1.5, c.y + 3.8),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + 1.5, c.y - 1.2),
                    egui::pos2(c.x + 1.5, c.y + 3.8),
                ],
                stroke,
            );
        }
    }

    resp
}
