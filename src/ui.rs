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
use crate::theme::UiPalette;
use std::time::{Duration, Instant};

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

/// One flattened menu entry: a runnable block with its display data.
/// `blade`/`block` index back into the config for launching.
#[derive(Debug, Clone)]
pub struct SectorDef {
    pub label: String,
    pub icon: Option<String>,
    pub desc: String,
    pub badge: Option<String>,
    pub accent: String,
    /// Blade tag, shown once per blade (first sector only). `None` hides it.
    pub tag: Option<String>,
    pub blade: usize,
    pub block: usize,
}

/// Everything the overlay needs. Immutable per run: the shell (`shell`)
/// owns animation/selection state separately and passes a fresh frame to
/// `render` on every draw.
pub struct OverlaySpec {
    pub monitor: (f64, f64),
    pub origin: (f64, f64),
    pub true_cursor: (f64, f64),
    pub hub_radius: f64,
    pub layout: FanLayout,
    pub palette: UiPalette,
    pub items: Vec<SectorDef>,
    pub reduced_motion: bool,
    pub hold_release: bool,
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
/// Also returns the focused monitor index (`focused: true` in Hyprland IPC),
/// or `None` when the compositor names none.
pub fn fetch_compositor_state(
) -> Result<(Vec<CompositorMonitor>, Cursor, Option<usize>), HardeningError> {
    use crate::hardening::{parse_cursor, parse_monitors};
    let monitors_raw = run_hyprctl(&["monitors", "-j"])?;
    let cursor_raw = run_hyprctl(&["cursorpos", "-j"])?;
    let parsed = parse_monitors(monitors_raw.trim())?;
    let scales = parse_monitor_scales(&monitors_raw);
    let focused = focused_monitor_index(&monitors_raw);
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
    Ok((monitors, cursor, focused))
}

/// Index of the monitor with `focused: true` in `hyprctl monitors -j`,
/// or `None` when absent/unparseable. Best-effort: callers fall back to the
/// cursor monitor.
pub fn focused_monitor_index(src: &str) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_str(src).ok()?;
    value.as_array()?.iter().position(|m| {
        m.get("focused")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    })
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
    use crate::render;
    use gtk4::glib::ControlFlow;
    use gtk4::prelude::*;
    use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// Open animation: scale 0.9→1.0 + fade over 140ms, 15ms stagger/item.
    const OPEN_MS: f32 = 140.0;
    const STAGGER_MS: f32 = 15.0;
    /// Hover swell target.
    const HOVER_SCALE: f32 = 1.05;

    fn ease_out_cubic(t: f32) -> f32 {
        1.0 - (1.0 - t).powi(3)
    }

    /// Shared mutable UI state. The overlay spec is immutable per run;
    /// everything here changes with time and input.
    struct State {
        hover: Cell<Option<usize>>,
        kbd: Cell<Option<usize>>,
        /// Last known cursor position in surface coords, for the glow.
        pointer: RefCell<(f64, f64)>,
        /// False until the first motion event (no corner glow at open).
        pointer_seen: Cell<bool>,
        hover_scale: RefCell<Vec<f32>>,
        open_t0: Instant,
        last_frame: RefCell<Instant>,
        tick_on: Cell<bool>,
        texts: RefCell<Option<render::TextCache>>,
        outcome: RefCell<Option<OverlayOutcome>>,
    }

    /// Effective selection: live hover wins, keyboard selection persists.
    fn selected(state: &State) -> Option<usize> {
        let h = state.hover.get();
        if h.is_some() {
            h
        } else {
            state.kbd.get()
        }
    }

    fn finish(state: &Rc<State>, app: &gtk4::Application, outcome: OverlayOutcome) {
        if state.outcome.borrow().is_none() {
            *state.outcome.borrow_mut() = Some(outcome);
            app.quit();
        }
    }

    /// Open the full-monitor overlay and run until the user picks or dismisses.
    ///
    /// Left-click selects via [`crate::geometry::hit_test`] (angle only, any
    /// distance past the hub); hub/empty click, right-click, `Esc` or focus
    /// loss dismisses. The window is destroyed before this returns so the
    /// blur fade starts immediately (Gate 7 spawns only after return).
    pub fn run_overlay(app_id: &str, spec: OverlaySpec) -> OverlayOutcome {
        let n = spec.layout.blades.len();
        let state = Rc::new(State {
            hover: Cell::new(None),
            kbd: Cell::new(None),
            pointer: RefCell::new((0.0, 0.0)),
            pointer_seen: Cell::new(false),
            hover_scale: RefCell::new(vec![1.0; n]),
            open_t0: Instant::now(),
            last_frame: RefCell::new(Instant::now()),
            tick_on: Cell::new(false),
            texts: RefCell::new(None),
            outcome: RefCell::new(None),
        });
        let app = gtk4::Application::new(Some(app_id), Default::default());
        let spec = Rc::new(spec);
        let state_out = Rc::clone(&state);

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

            // Transparent window so the compositor blur shows through.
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
                let state = Rc::clone(&state);
                area.set_draw_func(move |_, cr, _, _| {
                    // Build pango layouts once per run from the live context.
                    if state.texts.borrow().is_none() {
                        let items: Vec<render::SectorItem> = spec
                            .items
                            .iter()
                            .map(|it| render::SectorItem {
                                icon: it.icon.as_deref(),
                                label: &it.label,
                                desc: &it.desc,
                                badge: it.badge.as_deref(),
                                accent: &it.accent,
                                tag: it.tag.as_deref(),
                            })
                            .collect();
                        state.texts.replace(Some(render::build_texts(cr, &items)));
                    }
                    let now = Instant::now();
                    let elapsed = now.duration_since(state.open_t0).as_secs_f32() * 1000.0;
                    let alpha = if spec.reduced_motion {
                        1.0
                    } else {
                        ease_out_cubic((elapsed / OPEN_MS).clamp(0.0, 1.0))
                    };
                    let mut scales = Vec::with_capacity(n);
                    for i in 0..n {
                        let t = if spec.reduced_motion {
                            1.0
                        } else {
                            ease_out_cubic(
                                ((elapsed - i as f32 * STAGGER_MS) / OPEN_MS).clamp(0.0, 1.0),
                            )
                        };
                        scales.push(0.9 + 0.1 * t);
                    }
                    {
                        let hs = state.hover_scale.borrow();
                        for (i, s) in scales.iter_mut().enumerate() {
                            *s *= hs.get(i).copied().unwrap_or(1.0);
                        }
                    }
                    let sel = selected(&state);
                    let pointer = state.pointer_seen.get().then(|| *state.pointer.borrow());
                    let items: Vec<render::SectorItem> = spec
                        .items
                        .iter()
                        .map(|it| render::SectorItem {
                            icon: it.icon.as_deref(),
                            label: &it.label,
                            desc: &it.desc,
                            badge: it.badge.as_deref(),
                            accent: &it.accent,
                            tag: it.tag.as_deref(),
                        })
                        .collect();
                    let blank = render::HubLook { title: "", sub: "" };
                    let hub_owned;
                    let hub = match sel.and_then(|i| spec.items.get(i)) {
                        Some(it) => {
                            hub_owned = render::HubLook {
                                title: &it.label,
                                sub: &it.desc,
                            };
                            &hub_owned
                        }
                        None => &blank,
                    };
                    let texts = state.texts.borrow();
                    let texts = texts.as_ref().expect("texts built above");
                    render::draw_menu(
                        cr,
                        &render::MenuDraw {
                            layout: &spec.layout,
                            palette: &spec.palette,
                            items: &items,
                            hub,
                            sel,
                            alpha,
                            scales: &scales,
                            center: spec.origin,
                            hub_radius: spec.hub_radius,
                            pointer,
                        },
                        texts,
                    );
                });
            }

            // Frame-clock animation: interpolate hover swell, redraw while
            // anything moves, remove the callback when idle.
            let tick_area = area.clone();
            let tick_state = Rc::clone(&state);
            let tick_spec = Rc::clone(&spec);
            let ensure_tick = Rc::new(move || {
                if tick_state.tick_on.get() {
                    return;
                }
                tick_state.tick_on.set(true);
                let area = tick_area.clone();
                let state = Rc::clone(&tick_state);
                let spec = Rc::clone(&tick_spec);
                area.add_tick_callback(move |area, _| {
                    let now = Instant::now();
                    let dt = now.duration_since(*state.last_frame.borrow()).as_secs_f32();
                    *state.last_frame.borrow_mut() = now;
                    let sel = selected(&state);
                    let mut moving = false;
                    {
                        let mut hs = state.hover_scale.borrow_mut();
                        for (i, s) in hs.iter_mut().enumerate() {
                            let target = if sel == Some(i) { HOVER_SCALE } else { 1.0 };
                            if spec.reduced_motion {
                                *s = target;
                            } else {
                                *s += (target - *s) * (dt * 14.0).min(1.0);
                                if (*s - target).abs() > 0.001 {
                                    moving = true;
                                }
                            }
                        }
                    }
                    let elapsed = now.duration_since(state.open_t0).as_secs_f32() * 1000.0;
                    let open_ms = OPEN_MS + n as f32 * STAGGER_MS;
                    if !spec.reduced_motion && elapsed < open_ms + 50.0 {
                        moving = true;
                    }
                    area.queue_draw();
                    if moving {
                        ControlFlow::Continue
                    } else {
                        state.tick_on.set(false);
                        ControlFlow::Break
                    }
                });
            });
            // Kick off the open animation.
            {
                let ensure_tick = Rc::clone(&ensure_tick);
                ensure_tick();
            }

            // Hover tracking: angle selects at any distance past the hub.
            let motion = gtk4::EventControllerMotion::new();
            {
                let spec = Rc::clone(&spec);
                let state = Rc::clone(&state);
                let area = area.clone();
                let ensure_tick = Rc::clone(&ensure_tick);
                motion.connect_motion(move |_, x, y| {
                    let hit = crate::geometry::hit_test(
                        &spec.layout,
                        spec.hub_radius,
                        x - spec.origin.0,
                        y - spec.origin.1,
                    );
                    *state.pointer.borrow_mut() = (x, y);
                    if !state.pointer_seen.get() {
                        state.pointer_seen.set(true);
                    }
                    if state.hover.get() != hit {
                        state.hover.set(hit);
                        ensure_tick();
                    }
                    area.queue_draw();
                });
            }
            area.add_controller(motion);

            // Left-click launches; hub/empty/right-click dismisses.
            let click = gtk4::GestureClick::new();
            {
                let spec = Rc::clone(&spec);
                let state = Rc::clone(&state);
                let app = app.clone();
                click.connect_pressed(move |gesture, _, x, y| {
                    if gesture.current_button() == 3 {
                        finish(&state, &app, OverlayOutcome::Dismissed);
                        return;
                    }
                    let dx = x - spec.origin.0;
                    let dy = y - spec.origin.1;
                    if dx.hypot(dy) < spec.hub_radius {
                        finish(&state, &app, OverlayOutcome::Dismissed);
                        return;
                    }
                    let picked = crate::geometry::hit_test(&spec.layout, spec.hub_radius, dx, dy);
                    match picked.and_then(|i| spec.items.get(i)) {
                        Some(it) => finish(
                            &state,
                            &app,
                            OverlayOutcome::Selected {
                                blade: it.blade,
                                block: it.block,
                            },
                        ),
                        None => finish(&state, &app, OverlayOutcome::Dismissed),
                    }
                });
            }
            area.add_controller(click);

            // Keyboard: arrows/hjkl rotate, Enter launches, Esc closes,
            // 1-9 launch directly. Optional hold-release on Super key-up.
            let key = gtk4::EventControllerKey::new();
            {
                let spec = Rc::clone(&spec);
                let state = Rc::clone(&state);
                let app = app.clone();
                let area = area.clone();
                let ensure_tick = Rc::clone(&ensure_tick);
                key.connect_key_pressed(move |_, keyval, _, _| {
                    use gtk4::gdk::Key;
                    let n_items = spec.items.len();
                    let step = |state: &Rc<State>, dir: isize| {
                        let count = n_items as isize;
                        if count == 0 {
                            return;
                        }
                        let cur = selected(state).map(|i| i as isize).unwrap_or(if dir > 0 {
                            -1
                        } else {
                            0
                        });
                        let next = (cur + dir).rem_euclid(count) as usize;
                        state.kbd.set(Some(next));
                        state.hover.set(None);
                        ensure_tick();
                        area.queue_draw();
                    };
                    match keyval {
                        Key::Escape => {
                            finish(&state, &app, OverlayOutcome::Dismissed);
                            true.into()
                        }
                        Key::Return | Key::KP_Enter => {
                            match selected(&state).and_then(|i| spec.items.get(i)) {
                                Some(it) => finish(
                                    &state,
                                    &app,
                                    OverlayOutcome::Selected {
                                        blade: it.blade,
                                        block: it.block,
                                    },
                                ),
                                None => finish(&state, &app, OverlayOutcome::Dismissed),
                            }
                            true.into()
                        }
                        Key::Left | Key::h => {
                            step(&state, -1);
                            true.into()
                        }
                        Key::Right | Key::l => {
                            step(&state, 1);
                            true.into()
                        }
                        Key::Up | Key::k => {
                            step(&state, -1);
                            true.into()
                        }
                        Key::Down | Key::j => {
                            step(&state, 1);
                            true.into()
                        }
                        _ => {
                            if let Some(d) = keyval.to_unicode().and_then(|c| c.to_digit(10)) {
                                if (1..=9).contains(&d) {
                                    let idx = d as usize - 1;
                                    match spec.items.get(idx) {
                                        Some(it) => finish(
                                            &state,
                                            &app,
                                            OverlayOutcome::Selected {
                                                blade: it.blade,
                                                block: it.block,
                                            },
                                        ),
                                        None => finish(&state, &app, OverlayOutcome::Dismissed),
                                    }
                                    return true.into();
                                }
                            }
                            false.into()
                        }
                    }
                });
            }
            window.add_controller(key);

            let key_up = gtk4::EventControllerKey::new();
            {
                let state = Rc::clone(&state);
                let app = app.clone();
                let spec = Rc::clone(&spec);
                key_up.connect_key_released(move |_, keyval, _, _| {
                    use gtk4::gdk::Key;
                    if spec.hold_release && (keyval == Key::Super_L || keyval == Key::Super_R) {
                        if let Some(i) = selected(&state).and_then(|i| spec.items.get(i)) {
                            finish(
                                &state,
                                &app,
                                OverlayOutcome::Selected {
                                    blade: i.blade,
                                    block: i.block,
                                },
                            );
                        }
                    }
                });
            }
            window.add_controller(key_up);

            // Focus loss dismisses (click on another workspace, etc.).
            {
                let state = Rc::clone(&state);
                let app = app.clone();
                window.connect_is_active_notify(move |window| {
                    if !window.is_active() && state.outcome.borrow().is_none() {
                        *state.outcome.borrow_mut() = Some(OverlayOutcome::Dismissed);
                        app.quit();
                    }
                });
            }

            window.set_child(Some(&area));
            window.present();
        });

        app.run_with_args::<&str>(&[]);
        let result = (*state_out.outcome.borrow()).unwrap_or(OverlayOutcome::Dismissed);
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
    use crate::render;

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
    fn focused_monitor_index_reads_hyprland_flag() {
        assert_eq!(
            focused_monitor_index(
                r#"[{"x":0,"y":0,"width":1920,"height":1080,"focused":false},
                    {"x":1920,"y":0,"width":1920,"height":1080,"focused":true}]"#
            ),
            Some(1)
        );
        assert_eq!(focused_monitor_index("[]"), None);
        assert_eq!(focused_monitor_index("not json"), None);
    }

    #[test]
    fn overlay_end_to_end_renders_without_panicking() {
        use gtk4::cairo;
        let geo = GeometryConfig::default();
        let layout = geometry::layout(&geo, 3, (480.0, 360.0), (240.0, 180.0)).unwrap();
        let palette = crate::theme::ui_palette(&crate::theme::builtin_fallback());
        let labels = ["A".to_string(), "B".to_string(), "C".to_string()];
        let descs = [
            "run a".to_string(),
            "run b".to_string(),
            "run c".to_string(),
        ];
        let icons: Vec<Option<String>> = vec![Some("x".to_string()), None, None];
        let badges = ["1".to_string(), "2".to_string(), "3".to_string()];
        let accents = [
            palette.accent.clone(),
            palette.accent.clone(),
            palette.accent.clone(),
        ];
        let items: Vec<render::SectorItem> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| render::SectorItem {
                icon: icons[i].as_deref(),
                label,
                desc: &descs[i],
                badge: Some(badges[i].as_str()),
                accent: &accents[i],
                tag: None,
            })
            .collect();
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, 480, 360).expect("image surface");
        let cr = cairo::Context::new(&surface).expect("cairo context");
        let texts = render::build_texts(&cr, &items);
        let hub = render::HubLook {
            title: "A",
            sub: "run a",
        };
        let scales = vec![1.0f32; 3];
        let draw = |sel: Option<usize>, alpha: f32| {
            render::draw_menu(
                &cr,
                &render::MenuDraw {
                    layout: &layout,
                    palette: &palette,
                    items: &items,
                    hub: &hub,
                    sel,
                    alpha,
                    scales: &scales,
                    center: (240.0, 180.0),
                    hub_radius: 58.0,
                    pointer: None,
                },
                &texts,
            );
        };
        // Closed, mid-open, open + hovered: no panics, valid surface.
        draw(None, 0.0);
        draw(None, 0.5);
        draw(Some(1), 1.0);
        assert!(surface.status().is_ok());
    }

    #[test]
    fn every_sector_center_hit_tests_to_itself() {
        // Drawn sectors and hit-testing agree at every radius: N=2..=12.
        // Mid-span hits; gap edges and hub miss; far outside still selects.
        use std::f64::consts::PI;
        let geo = GeometryConfig::default();
        for n in 2..=12usize {
            let l = geometry::layout(&geo, n, (1920.0, 1080.0), (960.0, 540.0)).unwrap();
            let slot = 2.0 * PI / n as f64;
            let rmid = (l.r_inner + l.r_outer) / 2.0;
            for (i, blade) in l.blades.iter().enumerate() {
                let mid = blade.center_angle;
                assert_eq!(
                    geometry::hit_test(
                        &l,
                        geometry::hub_radius(l.r_inner, 28.0),
                        rmid * mid.cos(),
                        rmid * mid.sin()
                    ),
                    Some(i),
                    "n={n} sector {i}"
                );
                // Sector centers stay exactly on the slot grid.
                let expected = -PI / 2.0 + slot * i as f64;
                assert!((blade.center_angle - expected).abs() < 1e-9);
                // Far outside the outer radius still selects by angle.
                assert_eq!(
                    geometry::hit_test(
                        &l,
                        geometry::hub_radius(l.r_inner, 28.0),
                        10000.0 * mid.cos(),
                        10000.0 * mid.sin()
                    ),
                    Some(i),
                    "n={n} far sector {i}"
                );
                // Gap midpoint selects nothing.
                let edge = blade.center_angle + slot / 2.0;
                assert_eq!(
                    geometry::hit_test(
                        &l,
                        geometry::hub_radius(l.r_inner, 28.0),
                        rmid * edge.cos(),
                        rmid * edge.sin()
                    ),
                    None,
                    "n={n} gap at sector {i}"
                );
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
