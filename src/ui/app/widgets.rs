//! Buttons, cards, progress bars and the colour theme.

use super::*;

pub(super) fn section_header(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(12.0).strong().color(TEXT_SEC));
    ui.add_space(6.0);
}

pub(super) fn section_header_with_right(
    ui: &mut egui::Ui,
    title: &str,
    right_ui: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(12.0).strong().color(TEXT_SEC));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right_ui);
    });
    ui.add_space(6.0);
}

pub(super) fn pill_badge(
    ui: &mut egui::Ui,
    text: &str,
    fg: Color32,
    fill: Color32,
    border: Color32,
) {
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

/// Eased 0..=1 progress of a time-based animation that started at `start`
/// (seconds, `ctx.input(|i| i.time)`). Keeps repainting until it finishes.
pub(super) fn time_progress(ctx: &egui::Context, start: f64, duration: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let t = ((now - start) as f32 / duration).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    egui::emath::easing::cubic_out(t)
}

/// A clickable card whose fill, border and warm drop shadow ease in on hover,
/// press and selection. `add_contents` receives the eased selection amount.
pub(super) fn animated_card(
    ui: &mut egui::Ui,
    id: egui::Id,
    selected: bool,
    base_fill: Color32,
    margin: egui::Margin,
    add_contents: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let sel_t = ctx.animate_bool_with_time(id.with("sel"), selected, ANIM_MED);

    // Reserve the widest stroke up front so the layout never jumps.
    let mut prepared = egui::Frame::NONE
        .stroke(Stroke::new(1.5, BORDER_SUBTLE))
        .corner_radius(11.0)
        .inner_margin(margin)
        .begin(ui);
    add_contents(&mut prepared.content_ui, sel_t);
    let resp = prepared.allocate_space(ui).interact(egui::Sense::click());

    let hover_t = ctx.animate_bool_with_time(id.with("hover"), resp.hovered(), ANIM_FAST);
    let press_t =
        ctx.animate_bool_with_time(id.with("press"), resp.is_pointer_button_down_on(), 0.08);
    let lift = hover_t * (1.0 - 0.7 * press_t);

    prepared.frame.fill = base_fill
        .lerp_to_gamma(BG_CARD_HOVER, hover_t * 0.6)
        .lerp_to_gamma(ACCENT_SOFT, sel_t);
    prepared.frame.stroke = Stroke::new(
        1.0 + 0.5 * sel_t,
        BORDER_SUBTLE
            .lerp_to_gamma(ACCENT_BORDER, hover_t)
            .lerp_to_gamma(ACCENT, sel_t),
    );
    prepared.frame.shadow = egui::Shadow {
        offset: [0, (1.0 + 4.0 * lift).round() as i8],
        blur: (3.0 + 14.0 * lift + 6.0 * sel_t).round() as u8,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(
            234,
            88,
            12,
            (5.0 + 30.0 * lift + 18.0 * sel_t).round() as u8,
        ),
    };
    prepared.paint(ui);

    if resp.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Soft highlight band sweeping across a filled progress bar.
pub(super) fn paint_shimmer(ui: &egui::Ui, fill_rect: egui::Rect) {
    if fill_rect.width() < 24.0 {
        return;
    }
    let time = ui.input(|i| i.time);
    let band_w = 70.0f32;
    let travel = fill_rect.width() + band_w * 2.0;
    let phase = ((time * 0.7).fract() as f32) * travel;
    let x0 = fill_rect.left() - band_w + phase;

    let clip = fill_rect.shrink2(Vec2::new(fill_rect.height() * 0.5, 0.0));
    let painter = ui.painter().with_clip_rect(clip);
    let clear = Color32::from_white_alpha(0);
    let bright = Color32::from_white_alpha(90);
    let mut mesh = egui::Mesh::default();
    let (top, bot) = (fill_rect.top(), fill_rect.bottom());
    for (x, c) in [
        (x0, clear),
        (x0 + band_w * 0.5, bright),
        (x0 + band_w, clear),
    ] {
        mesh.colored_vertex(egui::pos2(x, top), c);
        mesh.colored_vertex(egui::pos2(x, bot), c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    mesh.add_triangle(2, 3, 4);
    mesh.add_triangle(3, 4, 5);
    // No repaint request: only shown while scanning/recovering, where the
    // BUSY_FRAME heartbeat in `ui()` already drives frames.
    painter.add(egui::Shape::mesh(mesh));
}

/// Exponentially eases a stored value toward `target` (time constant `tau` seconds).
/// Unlike `animate_value_with_time` it never requests repaints itself, so a target
/// that changes every few milliseconds cannot push the UI to full refresh rate.
pub(super) fn ease_toward(ctx: &egui::Context, id: egui::Id, target: f32, tau: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let (prev, prev_t) = ctx
        .data(|d| d.get_temp::<(f32, f64)>(id))
        .unwrap_or((target, now));
    let dt = (now - prev_t).max(0.0) as f32;
    let k = 1.0 - (-dt / tau.max(1e-3)).exp();
    let mut v = prev + (target - prev) * k;
    if (target - v).abs() < 1e-3 {
        v = target;
    }
    ctx.data_mut(|d| d.insert_temp(id, (v, now)));
    v
}

/// Lightweight arc spinner. egui's `Spinner` requests a repaint every frame,
/// which would bypass the BUSY_FRAME cap.
pub(super) fn busy_spinner(ui: &mut egui::Ui, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let time = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = size * 0.5 - 2.0;
    let start = time * 6.0;
    let sweep = std::f32::consts::PI * 1.4;
    let n = 24;
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let a = start + sweep * i as f32 / n as f32;
            c + Vec2::new(a.cos(), a.sin()) * r
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(2.5, color)));
}

/// Rounded progress bar that eases toward `target` and shimmers while `busy`.
pub(super) fn smooth_progress_bar(
    ui: &mut egui::Ui,
    id: egui::Id,
    target: f32,
    width: f32,
    height: f32,
    busy: bool,
) -> f32 {
    let shown = ease_toward(ui.ctx(), id, target.clamp(0.0, 1.0), 0.18);
    let resp = ui.add(
        egui::ProgressBar::new(shown)
            .desired_width(width)
            .desired_height(height)
            .corner_radius(height * 0.5)
            .fill(ACCENT),
    );
    if busy {
        let mut fill_rect = resp.rect;
        fill_rect.set_width(resp.rect.width() * shown);
        paint_shimmer(ui, fill_rect);
    }
    shown
}

/// Green check badge that pops in with a slight overshoot.
pub(super) fn success_check(ui: &mut egui::Ui, t: f32) {
    let size = 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let scale = egui::emath::easing::back_out(t.clamp(0.0, 1.0));
    if scale <= 0.0 {
        return;
    }
    let c = rect.center();
    let r = size * 0.5 * scale;
    let p = ui.painter();
    p.circle_filled(c, r, EMERALD);
    let pts = vec![
        c + Vec2::new(-0.42, 0.02) * r,
        c + Vec2::new(-0.12, 0.32) * r,
        c + Vec2::new(0.45, -0.30) * r,
    ];
    p.add(egui::Shape::line(
        pts,
        Stroke::new(2.0 * scale.min(1.0), Color32::WHITE),
    ));
}

/// Segmented-control pill whose highlight fades in/out when it becomes active.
pub(super) fn pill_button(ui: &mut egui::Ui, active: bool, label: &str) -> egui::Response {
    let id = ui.make_persistent_id(("pill", label));
    let t = ui.ctx().animate_bool_with_time(id, active, ANIM_MED);
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .size(12.0)
                .strong()
                .color(TEXT_SEC.lerp_to_gamma(ACCENT, t)),
        )
        .fill(Color32::TRANSPARENT.lerp_to_gamma(ACCENT_SOFT, t))
        .stroke(Stroke::new(
            1.0,
            Color32::TRANSPARENT.lerp_to_gamma(ACCENT_BORDER, t),
        ))
        .corner_radius(7.0),
    )
}

pub(super) fn subtle_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(TEXT_PRI))
            .fill(BG_SUBTLE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(8.0),
    )
}

pub(super) fn primary_cta_button(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    fill: Color32,
    min_size: Vec2,
) -> egui::Response {
    // Stable across label changes such as "Recover (3) →".
    let id = ui.next_auto_id().with("cta_anim");
    let ctx = ui.ctx().clone();
    let en_t = ctx.animate_bool_with_time(id.with("enabled"), enabled, ANIM_MED);
    let hover_t = ctx.animate_bool_with_time(
        id.with("hover"),
        enabled
            && ctx
                .read_response(ui.next_auto_id())
                .is_some_and(|r| r.hovered()),
        ANIM_FAST,
    );

    let bg = BG_SUBTLE.lerp_to_gamma(fill, en_t);
    let bg = bg.lerp_to_gamma(Color32::from_rgb(249, 115, 22), hover_t * 0.55);
    let fg = TEXT_MUTED.lerp_to_gamma(Color32::WHITE, en_t);
    let stroke = Stroke::new(1.0, BORDER_SUBTLE.lerp_to_gamma(fill, en_t));

    // Warm glow painted behind the button on hover.
    let glow_idx = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.0).strong().color(fg))
            .fill(bg)
            .stroke(stroke)
            .corner_radius(9.0)
            .min_size(min_size),
    );
    if hover_t > 0.0 {
        let glow = egui::Shadow {
            offset: [0, (2.0 + 2.0 * hover_t).round() as i8],
            blur: (6.0 + 12.0 * hover_t).round() as u8,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(234, 88, 12, (80.0 * hover_t) as u8),
        };
        ui.painter()
            .set(glow_idx, glow.as_shape(resp.rect, CornerRadius::same(9)));
    }
    if resp.hovered() && enabled {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Brand mark; while `busy` the inner ring turns into a rotating arc.
pub(super) fn render_brand_mark(ui: &mut egui::Ui, size: f32, busy: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let busy_t = ui
        .ctx()
        .animate_bool_with_time(egui::Id::unique("brand_busy"), busy, ANIM_MED);
    let p = ui.painter();
    p.rect_filled(rect, 7.0, ACCENT);
    let c = rect.center();
    let r = size * 0.27;
    let ring = Stroke::new(2.0, Color32::WHITE);
    if busy_t <= 0.0 {
        p.circle_stroke(c, r, ring);
    } else {
        let time = ui.input(|i| i.time) as f32;
        let start = time * 5.0;
        // Arc shrinks from a full circle to 3/4 as busy_t rises.
        let sweep = std::f32::consts::TAU * (1.0 - 0.25 * busy_t);
        let n = 28;
        let pts: Vec<egui::Pos2> = (0..=n)
            .map(|i| {
                let a = start + sweep * i as f32 / n as f32;
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        // Busy frames are driven by the BUSY_FRAME heartbeat in `ui()`.
        p.add(egui::Shape::line(pts, ring));
    }
    p.circle_filled(c, size * 0.10, Color32::from_rgb(255, 237, 213));
}

pub(super) fn health_color(h: FileHealth) -> Color32 {
    match h {
        FileHealth::Existing | FileHealth::Intact | FileHealth::Resident => EMERALD,
        FileHealth::ZeroByte => TEXT_MUTED,
        FileHealth::LikelyTrimmedZero => RED,
        FileHealth::PartialOrCorrupted => AMBER,
        FileHealth::Overwritten => RED,
        FileHealth::NameOnly => TEXT_MUTED,
    }
}

pub(super) fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(11.0, 5.5);
        style.spacing.scroll.bar_width = 7.0;
        // Default (1/12 s) makes panel slides and collapsing headers look instant.
        style.animation_time = 0.22;

        let v = &mut style.visuals;
        *v = egui::Visuals::light();
        v.panel_fill = BG_SURFACE;
        v.window_fill = BG_CANVAS;
        v.faint_bg_color = Color32::from_rgb(250, 249, 247);
        v.extreme_bg_color = BG_SUBTLE;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        // Hand cursor on every button (top bar, pills, CTAs), not just the cards.
        v.interact_cursor = Some(egui::CursorIcon::PointingHand);

        let r = CornerRadius::same(7);
        v.widgets.noninteractive.bg_fill = BG_SURFACE;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SEC);
        v.widgets.noninteractive.corner_radius = r;

        v.widgets.inactive.bg_fill = BG_SUBTLE;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.inactive.corner_radius = r;

        v.widgets.hovered.bg_fill = BG_CARD_HOVER;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.hovered.corner_radius = r;

        v.widgets.active.bg_fill = BG_CARD_HOVER;
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.active.corner_radius = r;
    });
}
