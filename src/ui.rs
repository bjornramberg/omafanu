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
/// This section needs a display and is exercised live (Gate 7), not by unit
/// tests. It renders the same [`OverlaySpec`] the tests cover.
#[cfg(not(test))]
pub mod shell {
    use super::*;
    use gtk4::cairo;
    use gtk4::prelude::*;
    use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
    use std::f64::consts::PI;

    /// Fill one annular sector `[r0, r1] × [a0, a1]` around `origin`.
    ///
    /// The outermost block of each blade gets a rounded outer cap: after the
    /// fill, the outer arc is stroked with round caps in the same color.
    fn fill_sector(
        cr: &cairo::Context,
        origin: (f64, f64),
        r0: f64,
        r1: f64,
        a0: f64,
        a1: f64,
        rounded_tip: bool,
    ) {
        cr.new_path();
        cr.arc(origin.0, origin.1, r1, a0, a1);
        cr.arc_negative(origin.0, origin.1, r0, a1, a0);
        cr.close_path();
        let _ = cr.fill();
        if rounded_tip {
            let corner = ((r1 - r0) / 3.0).clamp(2.0, 10.0);
            cr.set_line_width(corner * 2.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.new_path();
            cr.arc(origin.0, origin.1, r1 - corner, a0, a1);
            let _ = cr.stroke();
        }
    }

    /// Draw the whole overlay: scrim, tether, blades, labels.
    pub fn draw_overlay(cr: &cairo::Context, spec: &OverlaySpec) {
        // Scrim over the full monitor so compositor blur stays legible.
        let (r, g, b, _) = rgba(&spec.palette.scrim, 1.0);
        cr.set_source_rgba(r, g, b, f64::from(spec.palette.scrim_alpha));
        cr.paint().unwrap_or_default();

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
            let last = blade.blocks.len().saturating_sub(1);
            for (k, block) in blade.blocks.iter().enumerate() {
                let hovered = spec.hover.get() == Some((bi, k));
                let color = if hovered {
                    spec.hover_colors
                        .get(bi)
                        .unwrap_or(&spec.palette.blade_hover)
                } else {
                    &spec.palette.blade_bg
                };
                let (r, g, b, _) = rgba(color, 1.0);
                cr.set_source_rgba(r, g, b, if hovered { 0.98 } else { 0.92 });
                fill_sector(cr, spec.origin, block.r0, block.r1, a0, a1, k == last);

                // Label, clipped to the sector so text never widens a blade.
                if let Some(label) = spec.labels.get(bi).and_then(|l| l.get(k)) {
                    cr.save().unwrap_or_default();
                    cr.new_path();
                    cr.arc(spec.origin.0, spec.origin.1, block.r1, a0, a1);
                    cr.arc_negative(spec.origin.0, spec.origin.1, block.r0, a1, a0);
                    cr.close_path();
                    cr.clip();
                    let (fr, fg, fb, _) = rgba(&spec.palette.blade_fg, 1.0);
                    cr.set_source_rgba(fr, fg, fb, 1.0);
                    let mid = (block.r0 + block.r1) / 2.0;
                    let x = spec.origin.0 + mid * blade.center_angle.cos();
                    let y = spec.origin.1 + mid * blade.center_angle.sin();
                    if let Ok(ext) = cr.text_extents(label) {
                        cr.move_to(x - ext.width() / 2.0, y + ext.height() / 2.0);
                        cr.show_text(label).unwrap_or_default();
                    }
                    cr.restore().unwrap_or_default();
                }
            }
            // Blade separator glow on hover.
            if spec.hover.get().is_some_and(|(hbi, _)| hbi == bi) {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
                cr.set_line_width(1.0);
                cr.new_path();
                cr.arc(
                    spec.origin.0,
                    spec.origin.1,
                    blade.blocks[last].r1 + 2.0,
                    a0,
                    a1,
                );
                let _ = cr.stroke();
            }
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
