//! Gate 6 — layer-shell overlay UI (§3, §5).
//!
//! Split into two layers:
//!
//! * **Pure core** (everything outside [`shell`]): monitor picking, mode→
//!   logical pixel conversion, color handling, and the draw model. Fully
//!   unit-tested, no display needed.
//! * **GTK shell** ([`shell`]): `OVERLAY` + `EXCLUSIVE` layer surface, Cairo
//!   sector drawing, hover highlight, edge tether. Needs a compositor;
//!   validated live in Gate 7 integration.
//!
//! Angle convention: screen space, `y` down. `θ = atan2(dy, dx)` with `dy`
//! down, so `-90°` is straight up. The geometry engine uses the same
//! convention, and Cairo arcs sweep clockwise in device space, so layout
//! angles feed directly into `cairo::Context::arc`.

#![allow(dead_code)] // staging: wired into the launch path in Gate 7

use crate::geometry::FanLayout;
use crate::hardening::{Cursor, HardeningError, Monitor};
use crate::theme::Palette;
use std::cell::Cell;
use std::time::Duration;

/// Namespace matching the Hyprland `layerrule` (`hypr/omafanu.conf`).
pub const LAYER_NAMESPACE: &str = "omafanu";

/// Timeout for each `hyprctl` call (§8 focus-trap prevention).
pub const HYPRCTL_TIMEOUT: Duration = Duration::from_millis(500);

/// One compositor monitor: [`Monitor`] geometry from Hyprland. `x`/`y` are
/// global layout (logical) coordinates — the same space as `cursorpos` —
/// while `w`/`h` are mode (physical) pixels, converted by `scale`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompositorMonitor {
    pub mon: Monitor,
    pub scale: f64,
    pub transform: u32,
}

/// Convert monitor mode pixels to logical (drawing) pixels.
///
/// Hyprland `width`/`height` are mode pixels; the layer surface draws in
/// logical pixels, i.e. mode ÷ scale. Odd transforms (90°/270°) swap axes.
/// Unknown scales (≤ 0, non-finite) fall back to 1.0 rather than vanishing.
pub fn to_logical_size(mon: &CompositorMonitor) -> (f64, f64) {
    let scale = if mon.scale.is_finite() && mon.scale > 0.0 {
        mon.scale
    } else {
        1.0
    };
    let (w, h) = (mon.mon.w / scale, mon.mon.h / scale);
    if mon.transform % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Convert a global layout point (e.g. cursor) to surface-logical pixels:
/// a pure origin offset. Both the cursor and the monitor origin are already
/// logical, so no scale division happens here (dividing again would squeeze
/// the fan toward the top-left on scaled monitors).
pub fn to_logical_point(mon: &CompositorMonitor, x: f64, y: f64) -> (f64, f64) {
    (x - mon.mon.x, y - mon.mon.y)
}

/// The monitor as a logical-space rect for cursor matching: logical origin
/// plus logical size. `monitor_for_cursor` must see this shape, never the
/// raw mode-pixel rect.
pub fn logical_rect(mon: &CompositorMonitor) -> Monitor {
    let (w, h) = to_logical_size(mon);
    Monitor {
        x: mon.mon.x,
        y: mon.mon.y,
        w,
        h,
    }
}

/// Index of the monitor containing `cursor`, or `None` when the cursor is on
/// no known monitor. Layout coordinates may be negative (multi-monitor).
pub fn monitor_for_cursor(monitors: &[Monitor], cursor: &Cursor) -> Option<usize> {
    monitors.iter().position(|m| {
        cursor.x >= m.x && cursor.x < m.x + m.w && cursor.y >= m.y && cursor.y < m.y + m.h
    })
}

/// Best-effort GDK monitor match for a logical size: first exact-size match,
/// else `None` (caller leaves the surface unpinned and logs). Sizes are
/// compared with a 0.5px tolerance for fractional-scale rounding.
pub fn pick_gdk_monitor_index(sizes: &[(f64, f64)], logical: (f64, f64)) -> Option<usize> {
    sizes
        .iter()
        .position(|&(w, h)| (w - logical.0).abs() < 0.5 && (h - logical.1).abs() < 0.5)
}

/// Parse a `#rrggbb` color into `(r, g, b, a)` floats. Invalid hex falls back
/// to a fully opaque neutral gray so drawing never fails on theme data.
pub fn rgba(hex: &str, alpha: f64) -> (f64, f64, f64, f64) {
    let (r, g, b) = crate::theme::parse_hex_color(hex)
        .map(|[r, g, b]| (r, g, b))
        .unwrap_or((0x80, 0x80, 0x80));
    (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
        alpha.clamp(0.0, 1.0),
    )
}

/// Font size per block-0 radial length (§5.1 text scale).
pub fn label_font_size(block0_len: f64) -> f64 {
    if block0_len < 50.0 {
        10.0
    } else if block0_len < 66.0 {
        12.0
    } else if block0_len < 83.0 {
        14.0
    } else {
        16.0
    }
}

/// Inset corner radii `(inner, outer)` for a rounded annular-sector block.
///
/// Inner corners get 4px, outer tip corners 10px, each clamped to at most
/// 35% of the block's smallest edge (radial thickness or either arc length)
/// so fillets can never swallow the shape on small spans.
pub fn corner_radii(r0: f64, r1: f64, span: f64) -> (f64, f64) {
    let min_edge = (r1 - r0).min(r0 * span).min(r1 * span).max(0.0);
    let cap = 0.35 * min_edge;
    (4.0_f64.min(cap).max(0.0), 10.0_f64.min(cap).max(0.0))
}

/// Area-centroid radius of an annular sector: labels and icons sit here so
/// text mass balances across the block's area, not its mid-radius.
pub fn centroid_radius(r0: f64, r1: f64) -> f64 {
    if r1 <= r0 {
        return r0;
    }
    (2.0 / 3.0) * (r1.powi(3) - r0.powi(3)) / (r1.powi(2) - r0.powi(2))
}

/// Linear-sRGB mix of two hex colors: `t = 0` is fully `base`, `t = 1` fully
/// `over`. Invalid hex falls back to neutral gray (same as [`rgba`]).
pub fn mix_hex(base: &str, over: &str, t: f64) -> (f64, f64, f64) {
    let t = t.clamp(0.0, 1.0);
    let parse = |hex: &str| {
        crate::theme::parse_hex_color(hex)
            .map(|[r, g, b]| (r, g, b))
            .unwrap_or((0x80, 0x80, 0x80))
    };
    let (br, bg, bb) = parse(base);
    let (ovr, ovg, ovb) = parse(over);
    (
        (f64::from(br) * (1.0 - t) + f64::from(ovr) * t) / 255.0,
        (f64::from(bg) * (1.0 - t) + f64::from(ovg) * t) / 255.0,
        (f64::from(bb) * (1.0 - t) + f64::from(ovb) * t) / 255.0,
    )
}

/// Everything the draw function needs. `origin` is the *shifted* fan origin
/// in surface coordinates (cursor − monitor origin + layout shift);
/// `true_cursor` is the unshifted cursor for the tether line. `hover` uses
/// interior mutability so GTK motion/click handlers can update it through a
/// shared reference.
///
/// The spec owns its model data so it can be shared `'static` into GTK
/// closures.
pub struct OverlaySpec {
    pub monitor: (f64, f64),
    pub origin: (f64, f64),
    pub true_cursor: (f64, f64),
    pub deadzone: f64,
    pub font_size: f64,
    pub layout: FanLayout,
    pub palette: Palette,
    pub labels: Vec<Vec<String>>,
    /// Per-block icon glyphs (e.g. emoji or nerd-font), parallel to `labels`.
    /// `None` draws the label alone.
    pub icons: Vec<Vec<Option<String>>>,
    /// Per-blade tags drawn along the blade near the hub, parallel to
    /// `layout.blades`. `None` draws nothing.
    pub tags: Vec<Option<String>>,
    /// Per-blade hover color (base palette hover where the blade has no
    /// `color` override), parallel to `layout.blades`.
    pub hover_colors: Vec<String>,
    pub hover: Cell<Option<(usize, usize)>>,
}

impl OverlaySpec {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        monitor: (f64, f64),
        origin: (f64, f64),
        true_cursor: (f64, f64),
        deadzone: f64,
        font_size: f64,
        layout: FanLayout,
        palette: Palette,
        labels: Vec<Vec<String>>,
        icons: Vec<Vec<Option<String>>>,
        tags: Vec<Option<String>>,
        hover_colors: Vec<String>,
    ) -> Self {
        Self {
            monitor,
            origin,
            true_cursor,
            deadzone,
            font_size,
            layout,
            palette,
            labels,
            icons,
            tags,
            hover_colors,
            hover: Cell::new(None),
        }
    }
}

/// Outcome of one overlay run: what the user picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayOutcome {
    Selected { blade: usize, block: usize },
    Dismissed,
}

/// Run one `hyprctl` invocation with [`HYPRCTL_TIMEOUT`]. Kills the child on
/// timeout instead of blocking the overlay path.
pub fn run_hyprctl(args: &[&str]) -> Result<String, HardeningError> {
    use std::io::Read as _;

    let mut child = std::process::Command::new("hyprctl")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| HardeningError {
            msg: format!("hyprctl {}: cannot spawn: {e}", args.join(" ")),
        })?;

    let mut stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = stdout
            .as_mut()
            .map(|out| out.read_to_end(&mut buf))
            .unwrap_or(Ok(0));
        let _ = tx.send(res.map(|_| buf));
    });

    match rx.recv_timeout(HYPRCTL_TIMEOUT) {
        Ok(Ok(buf)) => {
            let _ = child.wait();
            String::from_utf8(buf).map_err(|e| HardeningError {
                msg: format!("hyprctl {}: non-UTF8 output: {e}", args.join(" ")),
            })
        }
        Ok(Err(e)) => Err(HardeningError {
            msg: format!("hyprctl {}: read failed: {e}", args.join(" ")),
        }),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(HardeningError {
                msg: format!(
                    "hyprctl {}: timed out after {:?}",
                    args.join(" "),
                    HYPRCTL_TIMEOUT
                ),
            })
        }
    }
}

/// Fetch monitors + cursor from the compositor. Trims Hyprland's stray
/// leading/trailing whitespace before the defensive parse (§8). Scales and
/// transforms are aligned with monitor order, defaulting to `(1.0, 0)`.
pub fn fetch_compositor_state() -> Result<(Vec<CompositorMonitor>, Cursor), HardeningError> {
    use crate::hardening::{parse_cursor, parse_monitors};
    let monitors_raw = run_hyprctl(&["monitors", "-j"])?;
    let cursor_raw = run_hyprctl(&["cursorpos", "-j"])?;
    let parsed = parse_monitors(monitors_raw.trim())?;
    let scales = parse_monitor_scales(&monitors_raw);
    let monitors = parsed
        .into_iter()
        .enumerate()
        .map(|(i, mon)| {
            let (scale, transform) = scales.get(i).copied().unwrap_or((1.0, 0));
            CompositorMonitor {
                mon,
                scale,
                transform,
            }
        })
        .collect();
    let cursor = parse_cursor(cursor_raw.trim())?;
    Ok((monitors, cursor))
}

/// Extract per-monitor `(scale, transform)` aligned with `parse_monitors`
/// order. Missing/invalid entries default to `(1.0, 0)`; never fails.
pub fn parse_monitor_scales(src: &str) -> Vec<(f64, u32)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(src) else {
        return Vec::new();
    };
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|entry| {
            let scale = entry
                .get("scale")
                .and_then(serde_json::Value::as_f64)
                .filter(|s| s.is_finite() && *s > 0.0)
                .unwrap_or(1.0);
            let transform = entry
                .get("transform")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as u32;
            (scale, transform)
        })
        .collect()
}

/// Cairo sector rendering + GTK layer-shell shell.
///
/// [`draw_overlay`] is exercised headlessly by the render smoke test below
/// (the Cairo image backend needs no display); only [`run_overlay`] needs a
/// compositor.
pub mod shell {
    use super::*;
    use gtk4::cairo;
    use gtk4::prelude::*;
    use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
    use std::f64::consts::PI;

    /// Normalize a fillet sweep to increasing angle (our traversal direction).
    fn sweep_to(start: f64, end: f64) -> (f64, f64) {
        let mut end = end;
        while end <= start {
            end += 2.0 * PI;
        }
        (start, end)
    }

    /// Trace a closed annular-sector path with inset corner arcs around
    /// `origin`: `ci`-radius fillets on the inner corners, `co` on the outer
    /// tip. Caller paints from the traced path (fill, then hairline stroke).
    #[allow(clippy::too_many_arguments)]
    fn trace_rounded_sector(
        cr: &cairo::Context,
        origin: (f64, f64),
        r0: f64,
        r1: f64,
        a0: f64,
        a1: f64,
        ci: f64,
        co: f64,
    ) {
        let (ox, oy) = origin;
        let pt = |r: f64, a: f64| (ox + r * a.cos(), oy + r * a.sin());
        // Fillet around `center` from `from` to `to` (convex, traversal order).
        let fillet =
            |cr: &cairo::Context, center: (f64, f64), r: f64, from: (f64, f64), to: (f64, f64)| {
                let s = (from.1 - center.1).atan2(from.0 - center.0);
                let e = (to.1 - center.1).atan2(to.0 - center.0);
                let (s, e) = sweep_to(s, e);
                cr.arc(center.0, center.1, r, s, e);
            };
        let dai = ci / r0; // inner angular inset
        let dao = co / r1; // outer angular inset

        // Inner-start: walk outward along radial a0.
        let start = pt(r0 + ci, a0);
        cr.new_path();
        cr.move_to(start.0, start.1);
        let up_a0 = pt(r1 - co, a0);
        cr.line_to(up_a0.0, up_a0.1);
        // Outer-start fillet: radial a0 -> outer arc.
        fillet(cr, pt(r1 - co, a0 + dao), co, up_a0, pt(r1, a0 + dao));
        // Outer arc.
        cr.arc(ox, oy, r1, a0 + dao, a1 - dao);
        // Outer-end fillet: outer arc -> radial a1.
        fillet(
            cr,
            pt(r1 - co, a1 - dao),
            co,
            pt(r1, a1 - dao),
            pt(r1 - co, a1),
        );
        // Radial a1, inward.
        let down_a1 = pt(r0 + ci, a1);
        cr.line_to(down_a1.0, down_a1.1);
        // Inner-end fillet: radial a1 -> inner arc.
        fillet(cr, pt(r0 + ci, a1 - dai), ci, down_a1, pt(r0, a1 - dai));
        // Inner arc back.
        cr.arc_negative(ox, oy, r0, a1 - dai, a0 + dai);
        // Inner-start fillet: inner arc -> radial a0.
        fillet(cr, pt(r0 + ci, a0 + dai), ci, pt(r0, a0 + dai), start);
        cr.close_path();
    }

    /// Draw the whole overlay: scrim, hub, tether, blades, labels, tags.
    pub fn draw_overlay(cr: &cairo::Context, spec: &OverlaySpec) {
        // Scrim over the full monitor so compositor blur stays legible.
        let (r, g, b, _) = rgba(&spec.palette.scrim, 1.0);
        cr.set_source_rgba(r, g, b, f64::from(spec.palette.scrim_alpha));
        cr.paint().unwrap_or_default();

        // Deadzone hub: 1px ring + center dot. The hub selects nothing.
        let (fr, fg, fb, _) = rgba(&spec.palette.blade_fg, 1.0);
        cr.set_source_rgba(fr, fg, fb, 0.30);
        cr.set_line_width(1.0);
        cr.new_path();
        cr.arc(spec.origin.0, spec.origin.1, spec.deadzone, 0.0, 2.0 * PI);
        let _ = cr.stroke();
        cr.set_source_rgba(fr, fg, fb, 0.50);
        cr.arc(spec.origin.0, spec.origin.1, 3.0, 0.0, 2.0 * PI);
        let _ = cr.fill();

        // Tether from the shifted origin back to the true cursor.
        let shift = (
            spec.origin.0 - spec.true_cursor.0,
            spec.origin.1 - spec.true_cursor.1,
        );
        if shift.0.hypot(shift.1) > 1.0 {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
            cr.set_line_width(1.5);
            cr.move_to(spec.origin.0, spec.origin.1);
            cr.line_to(spec.true_cursor.0, spec.true_cursor.1);
            let _ = cr.stroke();
            cr.arc(spec.true_cursor.0, spec.true_cursor.1, 3.0, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }

        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
        cr.set_font_size(spec.font_size);

        for (bi, blade) in spec.layout.blades.iter().enumerate() {
            let a0 = blade.center_angle - blade.span / 2.0;
            let a1 = blade.center_angle + blade.span / 2.0;
            for (k, block) in blade.blocks.iter().enumerate() {
                let hovered = spec.hover.get() == Some((bi, k));
                let accent = spec
                    .hover_colors
                    .get(bi)
                    .unwrap_or(&spec.palette.blade_hover);
                let (ci, co) = corner_radii(block.r0, block.r1, blade.span);

                // Fill: base 0.82 alpha, hovered mixes in accent 0.18.
                if hovered {
                    let (mr, mg, mb) = mix_hex(&spec.palette.blade_bg, accent, 0.18);
                    cr.set_source_rgba(mr, mg, mb, 0.82);
                } else {
                    let (br, bg, bb, _) = rgba(&spec.palette.blade_bg, 1.0);
                    cr.set_source_rgba(br, bg, bb, 0.82);
                }
                trace_rounded_sector(cr, spec.origin, block.r0, block.r1, a0, a1, ci, co);
                let _ = cr.fill_preserve();
                // Hairline: muted border, or 1.5px accent when hovered.
                // Accent is reserved for the hover state — no glows, no shadows.
                if hovered {
                    let (ar, ag, ab, _) = rgba(accent, 1.0);
                    cr.set_source_rgba(ar, ag, ab, 1.0);
                    cr.set_line_width(1.5);
                } else {
                    let (br, bg, bb, _) = rgba(&spec.palette.blade_border, 1.0);
                    cr.set_source_rgba(br, bg, bb, 1.0);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();

                // Icon + horizontal label at the area centroid, clipped to
                // the rounded block so text never widens a blade.
                let label = spec
                    .labels
                    .get(bi)
                    .and_then(|l| l.get(k))
                    .map(String::as_str)
                    .unwrap_or("");
                if !label.trim().is_empty() {
                    let icon = spec
                        .icons
                        .get(bi)
                        .and_then(|row| row.get(k))
                        .and_then(|o| o.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let text = match icon {
                        Some(glyph) => format!("{glyph} {label}"),
                        None => label.to_string(),
                    };
                    let _ = cr.save();
                    trace_rounded_sector(cr, spec.origin, block.r0, block.r1, a0, a1, ci, co);
                    cr.clip();
                    let (lr, lg, lb, _) = rgba(&spec.palette.blade_fg, 1.0);
                    cr.set_source_rgba(lr, lg, lb, 1.0);
                    let rc = centroid_radius(block.r0, block.r1);
                    let x = spec.origin.0 + rc * blade.center_angle.cos();
                    let y = spec.origin.1 + rc * blade.center_angle.sin();
                    if let Ok(ext) = cr.text_extents(&text) {
                        cr.move_to(x - ext.width() / 2.0, y + ext.height() / 2.0);
                        cr.show_text(&text).unwrap_or_default();
                    }
                    cr.restore().unwrap_or_default();
                }
            }
        }

        // Blade tags: muted 10px uppercase along the blade, just outside hub.
        cr.set_font_size(10.0);
        for (bi, blade) in spec.layout.blades.iter().enumerate() {
            let tag = spec
                .tags
                .get(bi)
                .and_then(|t| t.as_deref())
                .map(str::trim)
                .filter(|t| !t.is_empty());
            let Some(tag) = tag else { continue };
            let text = tag.to_uppercase();
            let r_tag = spec.deadzone + 10.0;
            let px = spec.origin.0 + r_tag * blade.center_angle.cos();
            let py = spec.origin.1 + r_tag * blade.center_angle.sin();
            let (mr, mg, mb, _) = rgba(&spec.palette.blade_border, 1.0);
            cr.set_source_rgba(mr, mg, mb, 1.0);
            let _ = cr.save();
            cr.translate(px, py);
            // Radial reading direction; flip left-pointing blades so text is
            // never upside-down (then it reads inward instead).
            let mut ang = blade.center_angle;
            if ang.cos() < 0.0 {
                ang += PI;
            }
            cr.rotate(ang);
            if let Ok(ext) = cr.text_extents(&text) {
                cr.move_to(-ext.width() / 2.0, ext.height() / 2.0);
                cr.show_text(&text).unwrap_or_default();
            }
            cr.restore().unwrap_or_default();
        }
    }

    /// Open the full-monitor overlay on the GDK monitor whose size matches the
    /// logical monitor (or the compositor's choice when none matches) and run
    /// until the user picks or dismisses.
    ///
    /// Left-click selects via [`crate::geometry::hit_test`] in the shifted
    /// frame, right-click / `Esc` / focus loss dismisses. The window is
    /// destroyed before this returns so the blur fade starts immediately
    /// (Gate 7 spawns only after return).
    pub fn run_overlay(app_id: &str, spec: OverlaySpec) -> OverlayOutcome {
        use std::cell::RefCell;
        use std::rc::Rc;

        let outcome: Rc<RefCell<Option<OverlayOutcome>>> = Rc::new(RefCell::new(None));
        let outcome_cb = Rc::clone(&outcome);
        let app = gtk4::Application::new(Some(app_id), Default::default());
        let spec = Rc::new(spec);

        app.connect_activate(move |app| {
            let window = gtk4::ApplicationWindow::new(app);
            window.init_layer_shell();
            window.set_namespace(Some(LAYER_NAMESPACE));
            window.set_layer(Layer::Overlay);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
            for edge in [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
                window.set_anchor(edge, true);
                window.set_margin(edge, 0);
            }
            window.set_exclusive_zone(-1);
            window.set_decorated(false);

            if let Some(display) = gtk4::gdk::Display::default() {
                let monitors = display.monitors();
                let mut sizes = Vec::new();
                for i in 0..monitors.n_items() {
                    if let Some(obj) = monitors.item(i) {
                        if let Ok(mon) = obj.downcast::<gtk4::gdk::Monitor>() {
                            let geo = mon.geometry();
                            sizes.push((f64::from(geo.width()), f64::from(geo.height())));
                        }
                    }
                }
                if let Some(index) = pick_gdk_monitor_index(&sizes, spec.monitor) {
                    if let Some(obj) = monitors.item(index as u32) {
                        if let Ok(mon) = obj.downcast::<gtk4::gdk::Monitor>() {
                            window.set_monitor(Some(&mon));
                        }
                    }
                }
            }

            // Transparent window so the blurred desktop shows through the scrim.
            if let Some(display) = gtk4::gdk::Display::default() {
                let css = gtk4::CssProvider::new();
                css.load_from_data("window { background: transparent; }");
                gtk4::style_context_add_provider_for_display(
                    &display,
                    &css,
                    gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }

            let area = gtk4::DrawingArea::new();
            area.set_hexpand(true);
            area.set_vexpand(true);
            {
                let spec = Rc::clone(&spec);
                area.set_draw_func(move |_, cr, _, _| draw_overlay(cr, &spec));
            }

            // Hover tracking: must match `hit_test` exactly.
            let motion = gtk4::EventControllerMotion::new();
            {
                let spec = Rc::clone(&spec);
                let area = area.clone();
                motion.connect_motion(move |_, x, y| {
                    let hit = crate::geometry::hit_test(
                        &spec.layout,
                        spec.deadzone,
                        x - spec.origin.0,
                        y - spec.origin.1,
                    );
                    if spec.hover.get() != hit {
                        spec.hover.set(hit);
                        area.queue_draw();
                    }
                });
            }
            area.add_controller(motion);

            // Left-click selects, right-click dismisses.
            let click = gtk4::GestureClick::new();
            {
                let spec = Rc::clone(&spec);
                let outcome = Rc::clone(&outcome_cb);
                let app = app.clone();
                click.connect_pressed(move |gesture, _, x, y| {
                    if gesture.current_button() == 3 {
                        *outcome.borrow_mut() = Some(OverlayOutcome::Dismissed);
                        app.quit();
                        return;
                    }
                    let picked = crate::geometry::hit_test(
                        &spec.layout,
                        spec.deadzone,
                        x - spec.origin.0,
                        y - spec.origin.1,
                    );
                    *outcome.borrow_mut() = Some(match picked {
                        Some((blade, block)) => OverlayOutcome::Selected { blade, block },
                        None => OverlayOutcome::Dismissed,
                    });
                    app.quit();
                });
            }
            area.add_controller(click);

            // Esc dismisses immediately.
            let key = gtk4::EventControllerKey::new();
            {
                let outcome = Rc::clone(&outcome_cb);
                let app = app.clone();
                key.connect_key_pressed(move |_, keyval, _, _| {
                    if keyval == gtk4::gdk::Key::Escape {
                        *outcome.borrow_mut() = Some(OverlayOutcome::Dismissed);
                        app.quit();
                        return true.into();
                    }
                    false.into()
                });
            }
            window.add_controller(key);

            // Focus loss dismisses (click on another workspace, etc.).
            {
                let outcome = Rc::clone(&outcome_cb);
                let app = app.clone();
                window.connect_is_active_notify(move |window| {
                    if !window.is_active() && outcome.borrow().is_none() {
                        *outcome.borrow_mut() = Some(OverlayOutcome::Dismissed);
                        app.quit();
                    }
                });
            }

            window.set_child(Some(&area));
            window.present();
        });

        app.run_with_args::<&str>(&[]);
        let result = (*outcome.borrow()).unwrap_or(OverlayOutcome::Dismissed);
        result
    }
}

/// Test seam: same timeout machinery against an arbitrary binary.
#[cfg(test)]
fn run_with_timeout_for_test(args: &[&str], timeout: Duration) -> Result<String, HardeningError> {
    use std::io::Read as _;
    let mut child = std::process::Command::new(args[0])
        .args(&args[1..])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| HardeningError {
            msg: format!("test spawn failed: {e}"),
        })?;
    let mut stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = stdout
            .as_mut()
            .map(|out| out.read_to_end(&mut buf))
            .unwrap_or(Ok(0));
        let _ = tx.send(res.map(|_| buf));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(buf)) => {
            let _ = child.wait();
            String::from_utf8(buf).map_err(|e| HardeningError {
                msg: format!("test output was not UTF-8: {e}"),
            })
        }
        Ok(Err(e)) => Err(HardeningError {
            msg: format!("test read failed: {e}"),
        }),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(HardeningError {
                msg: "timed out".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GeometryConfig;
    use crate::geometry;

    fn monitors() -> Vec<Monitor> {
        vec![
            Monitor {
                x: -1920.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            Monitor {
                x: 0.0,
                y: 0.0,
                w: 3840.0,
                h: 2160.0,
            },
        ]
    }

    #[test]
    fn picks_cursor_monitor_including_negative_origins() {
        let mons = monitors();
        assert_eq!(
            monitor_for_cursor(&mons, &Cursor { x: -10.0, y: 500.0 }),
            Some(0)
        );
        assert_eq!(
            monitor_for_cursor(&mons, &Cursor { x: 100.0, y: 100.0 }),
            Some(1)
        );
        assert_eq!(
            monitor_for_cursor(&mons, &Cursor { x: 5000.0, y: 1.0 }),
            None
        );
    }

    #[test]
    fn logical_conversion_divides_scale_and_swaps_on_rotation() {
        let mon = CompositorMonitor {
            mon: Monitor {
                x: 0.0,
                y: 0.0,
                w: 3840.0,
                h: 2160.0,
            },
            scale: 1.6,
            transform: 0,
        };
        // Local 0.57.2 observation: 3840x2160 @1.6 shows as 2400x1350.
        assert_eq!(to_logical_size(&mon), (2400.0, 1350.0));
        // Cursor and monitor origin share logical layout space: pure offset.
        assert_eq!(to_logical_point(&mon, 1920.0, 1080.0), (1920.0, 1080.0));

        let rotated = CompositorMonitor {
            transform: 1,
            ..mon
        };
        assert_eq!(to_logical_size(&rotated), (1350.0, 2400.0));

        let bogus = CompositorMonitor { scale: 0.0, ..mon };
        assert_eq!(to_logical_size(&bogus), (3840.0, 2160.0));

        // Offset monitor: cursor minus logical origin.
        let shifted = CompositorMonitor {
            mon: Monitor {
                x: 2400.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            scale: 1.0,
            transform: 0,
        };
        assert_eq!(to_logical_point(&shifted, 2500.0, 100.0), (100.0, 100.0));
    }

    #[test]
    fn logical_rect_pairs_logical_origin_with_logical_size() {
        let mon = CompositorMonitor {
            mon: Monitor {
                x: 2400.0,
                y: 0.0,
                w: 3840.0,
                h: 2160.0,
            },
            scale: 1.6,
            transform: 0,
        };
        let rect = logical_rect(&mon);
        assert_eq!(
            rect,
            Monitor {
                x: 2400.0,
                y: 0.0,
                w: 2400.0,
                h: 1350.0,
            }
        );
        // A logical-space cursor inside the rect matches it.
        assert_eq!(
            monitor_for_cursor(
                &[rect],
                &Cursor {
                    x: 2500.0,
                    y: 100.0
                }
            ),
            Some(0)
        );
        // A cursor past the logical edge matches nothing — while the old
        // mode-pixel rect (2400..6240) would wrongly claim it.
        assert_eq!(
            monitor_for_cursor(
                &[rect],
                &Cursor {
                    x: 5000.0,
                    y: 100.0
                }
            ),
            None
        );
    }

    #[test]
    fn gdk_pick_matches_size_with_tolerance() {
        let sizes = vec![(1920.0, 1080.0), (2400.2, 1350.1)];
        assert_eq!(pick_gdk_monitor_index(&sizes, (2400.0, 1350.0)), Some(1));
        assert_eq!(pick_gdk_monitor_index(&sizes, (800.0, 600.0)), None);
    }

    #[test]
    fn rgba_parses_and_falls_back() {
        assert_eq!(rgba("#ff0000", 1.0), (1.0, 0.0, 0.0, 1.0));
        let (r, g, b, a) = rgba("#ffffff", 0.5);
        assert!((r - 1.0).abs() < 1e-9 && (a - 0.5).abs() < 1e-9);
        assert!((g - 1.0).abs() < 1e-9 && (b - 1.0).abs() < 1e-9);
        // Invalid hex never breaks drawing.
        let gray = f64::from(0x80) / 255.0;
        assert_eq!(rgba("bogus", 2.0), (gray, gray, gray, 1.0));
    }

    #[test]
    fn corner_radii_follow_spec_and_clamp() {
        // Roomy shape: full 4px inner, 10px outer.
        let (ci, co) = corner_radii(100.0, 200.0, 0.7);
        assert_eq!((ci, co), (4.0, 10.0));
        // M block 0: inner arc (34*0.7) is the smallest edge.
        let (ci, co) = corner_radii(34.0, 92.0, 0.7);
        assert_eq!(ci, 4.0);
        assert!((co - 0.35 * 34.0 * 0.7).abs() < 1e-9);
        // Tiny shape: clamped to 35% of the smallest edge.
        let (ci, co) = corner_radii(34.0, 40.0, 0.7);
        assert!((ci - 0.35 * 6.0).abs() < 1e-9);
        assert!((co - 0.35 * 6.0).abs() < 1e-9);
        // Narrow span: arc length binds instead of the fixed radii.
        let (ci, co) = corner_radii(34.0, 92.0, 0.05);
        assert!(ci <= 0.35 * 34.0 * 0.05 + 1e-9);
        assert!(co <= 0.35 * 34.0 * 0.05 + 1e-9);
        assert!(ci >= 0.0 && co >= 0.0);
    }

    #[test]
    fn centroid_sits_inside_and_matches_formula() {
        let r = centroid_radius(34.0, 92.0);
        let expected =
            (2.0 / 3.0) * (92.0f64.powi(3) - 34.0f64.powi(3)) / (92.0f64.powi(2) - 34.0f64.powi(2));
        assert!((r - expected).abs() < 1e-9);
        assert!(r > 34.0 && r < 92.0);
        // Degenerate input cannot go backwards.
        assert_eq!(centroid_radius(50.0, 50.0), 50.0);
    }

    #[test]
    fn mix_hex_lerps_and_falls_back() {
        assert_eq!(mix_hex("#ff0000", "#0000ff", 0.0), (1.0, 0.0, 0.0));
        assert_eq!(mix_hex("#ff0000", "#0000ff", 1.0), (0.0, 0.0, 1.0));
        let (r, g, b) = mix_hex("#000000", "#ffffff", 0.18);
        assert!((r - 0.18).abs() < 1e-9 && (g - 0.18).abs() < 1e-9 && (b - 0.18).abs() < 1e-9);
        let gray = f64::from(0x80) / 255.0;
        assert_eq!(mix_hex("bogus", "also-bogus", 0.5), (gray, gray, gray));
    }

    #[test]
    fn draw_overlay_renders_without_panicking() {
        use gtk4::cairo;
        let geo = GeometryConfig::default();
        let layout = geometry::layout(&geo, &[3, 1], (480.0, 360.0), (240.0, 180.0)).unwrap();
        let palette = crate::theme::builtin_fallback();
        let labels = vec![
            vec!["T".to_string(), "B".to_string(), "O".to_string()],
            vec!["X".to_string()],
        ];
        let icons = vec![vec![Some("★".to_string()), None, None], vec![None]];
        let tags = vec![Some("daily".to_string()), None];
        let hover_colors = vec![palette.blade_hover.clone(), palette.blade_hover.clone()];
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, 480, 360).expect("image surface");
        let cr = cairo::Context::new(&surface).expect("cairo context");
        // Plain render: hub, blocks, icon+label, tag.
        let spec = OverlaySpec::new(
            (480.0, 360.0),
            (240.0, 180.0),
            (240.0, 180.0),
            geo.inner_deadzone_px,
            12.0,
            layout.clone(),
            palette.clone(),
            labels,
            icons,
            tags,
            hover_colors,
        );
        shell::draw_overlay(&cr, &spec);
        // Hovered render: accent border + mix fill path.
        spec.hover.set(Some((0, 1)));
        shell::draw_overlay(&cr, &spec);
        assert!(surface.status().is_ok());
    }

    #[test]
    fn every_sector_center_hit_tests_to_itself() {
        // Drawn wedges and hit-testing must agree on every edge: N=1..=N_max,
        // short and long blades mixed.
        let geo = GeometryConfig::default();
        let n_max = geometry::max_blades(&geo);
        for n in 1..=n_max {
            // Vary blade lengths across the fan.
            let counts: Vec<usize> = (0..n).map(|i| 1 + (i % 3)).collect();
            let layout = geometry::layout(&geo, &counts, (1920.0, 1080.0), (960.0, 540.0)).unwrap();
            for blade in &layout.blades {
                for (k, block) in blade.blocks.iter().enumerate() {
                    // Mid-sector point: mid angle, mid radius.
                    let r = (block.r0 + block.r1) / 2.0;
                    let x = r * blade.center_angle.cos();
                    let y = r * blade.center_angle.sin();
                    assert_eq!(
                        geometry::hit_test(&layout, geo.inner_deadzone_px, x, y),
                        Some((blade.index, k)),
                        "blade {} block {k} at n={n}",
                        blade.index
                    );
                    // ... and just outside the outer tip is empty.
                    let ro = block.r1 + geo.radial_gap_px / 2.0 + 0.5;
                    let outer_tip = blade.blocks.last().unwrap().r1;
                    if ro > outer_tip + 1.0 {
                        let ox = ro * blade.center_angle.cos();
                        let oy = ro * blade.center_angle.sin();
                        assert_eq!(
                            geometry::hit_test(&layout, geo.inner_deadzone_px, ox, oy),
                            None,
                            "past tip of blade {} at n={n}",
                            blade.index
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn monitor_scale_parsing_defaults_safely() {
        let scales = parse_monitor_scales(
            r#"[{"x":0,"y":0,"width":3840,"height":2160,"scale":1.6,"transform":0},
                {"x":3840,"y":0,"width":1920,"height":1080}]"#,
        );
        assert_eq!(scales, vec![(1.6, 0), (1.0, 0)]);
        assert!(parse_monitor_scales("not json").is_empty());
        assert!(parse_monitor_scales("{}").is_empty());
    }

    #[test]
    fn hyprctl_timeout_fires() {
        // `sleep` stands in for a hung compositor; must fail fast, not hang.
        let start = std::time::Instant::now();
        let res = super::run_with_timeout_for_test(&["sleep", "30"], Duration::from_millis(50));
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
