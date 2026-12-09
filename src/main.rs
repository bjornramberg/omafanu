use omafanu::{config, geometry, hardening, launch, theme, ui};

const APP_ID: &str = "dev.omafanu.app";

fn fail(code: i32, msg: impl std::fmt::Display) -> ! {
    eprintln!("omafanu: {msg}");
    std::process::exit(code);
}

/// Human-readable command summary for the hub subtitle when a block carries
/// no `description`. Never logged — display only.
fn exec_summary(block: &config::Block) -> String {
    let argv = block.exec.argv();
    let mut text = argv.join(" ");
    if text.chars().count() > 64 {
        text = text.chars().take(63).collect::<String>() + "…";
    }
    text
}

fn main() {
    // GTK4 opts into `ext_background_effect_manager_v1`, which tells the
    // compositor the client owns background effects — and GTK's default is
    // *no* blur, silently defeating our `layerrule blur`. Opt back out (per
    // https://wiki.hypr.land/faq/#blur) unless the user already chose, so the
    // compositor blurs behind the translucent overlay again. Must precede any
    // GTK initialization.
    if std::env::var_os("GDK_WAYLAND_DISABLE").is_none() {
        std::env::set_var("GDK_WAYLAND_DISABLE", "ext_background_effect_manager_v1");
    }

    // Lock-screen guard: never open over a locked session (§8).
    if hardening::lock_screen_active() {
        fail(3, "session is locked; refusing to open");
    }

    // Config: permission-gated read (§8) + schema validation (§4).
    // Malformed files exit non-zero with a field path.
    let path = config::default_config_path();
    if !path.exists() {
        fail(
            2,
            format!(
                "no config at {} — create it (see plugin.yaml in §4)",
                path.display()
            ),
        );
    }
    let src = hardening::read_config_file(&path)
        .unwrap_or_else(|e| fail(2, format!("invalid config: {e}")));
    let cfg =
        config::load_from_str(&src).unwrap_or_else(|e| fail(2, format!("invalid config: {e}")));

    // Flatten every block across blades into pie sectors, preserving launch
    // coordinates. Blade `color` becomes the sector accent override.
    let mut order: Vec<(usize, usize)> = Vec::new();
    for (bi, blade) in cfg.blades.iter().enumerate() {
        for (k, _) in blade.blocks.iter().enumerate() {
            order.push((bi, k));
        }
    }
    let n_max = geometry::max_sectors(&cfg.geometry);
    if order.is_empty() {
        fail(2, "invalid config: blades: must define at least 1 block");
    }
    if order.len() > n_max {
        fail(
            2,
            format!(
                "invalid config: items: got {}, maximum is {n_max} (N_max)",
                order.len()
            ),
        );
    }

    // Theme: data-only sync with overrides and contrast guard (§6).
    let palette = theme::resolve_palette(&cfg.theme);
    let ui_palette = theme::ui_palette(&palette);

    // Compositor: focused monitor if the compositor names one, else the
    // cursor's monitor, else the first. Matching happens in logical space.
    let (mons, cursor, focused) =
        ui::fetch_compositor_state().unwrap_or_else(|e| fail(1, format!("compositor: {e}")));
    if mons.is_empty() {
        fail(1, "compositor: no monitors returned");
    }
    let flat: Vec<hardening::Monitor> = mons.iter().map(ui::logical_rect).collect();
    let cursor_idx = ui::monitor_for_cursor(&flat, &cursor);
    let index = focused
        .filter(|&i| i < mons.len())
        .or(cursor_idx)
        .unwrap_or(0);
    let active = &mons[index];
    let logical = ui::to_logical_size(active);

    // Origin: cursor-anchored (default) or monitor-centered, then clamped so
    // the outer radius stays on screen. Hit-testing uses the shifted frame.
    let wanted = match cfg.menu.placement {
        config::Placement::Cursor => ui::to_logical_point(active, cursor.x, cursor.y),
        config::Placement::Monitor => (logical.0 / 2.0, logical.1 / 2.0),
    };
    let layout = geometry::layout(&cfg.geometry, order.len(), logical, wanted)
        .unwrap_or_else(|e| fail(2, format!("invalid config: {e}")));
    let origin = (
        wanted.0 + layout.origin_shift.0,
        wanted.1 + layout.origin_shift.1,
    );

    // Per-sector display data.
    let mut seen_blades = std::collections::HashSet::new();
    let items: Vec<ui::SectorDef> = order
        .iter()
        .enumerate()
        .map(|(i, &(bi, k))| {
            let blade = &cfg.blades[bi];
            let block = &blade.blocks[k];
            let accent = theme::apply_blade_override(&palette, blade.color.as_deref()).blade_hover;
            // One tag per blade, on its first sector.
            let tag = if seen_blades.insert(bi) {
                blade.tag.clone()
            } else {
                None
            };
            let desc = block
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| exec_summary(block));
            ui::SectorDef {
                label: block.label.clone(),
                icon: block.icon.clone(),
                desc,
                badge: if i < 9 {
                    Some(((i as u8 + b'1') as char).to_string())
                } else {
                    None
                },
                accent,
                tag,
                blade: bi,
                block: k,
            }
        })
        .collect();
    let hub_radius = geometry::hub_radius(layout.r_inner, cfg.geometry.inner_deadzone_px);
    let spec = ui::OverlaySpec {
        monitor: logical,
        origin,
        true_cursor: wanted,
        hub_radius,
        layout,
        palette: ui_palette,
        items,
        reduced_motion: cfg.menu.reduced_motion,
        hold_release: cfg.menu.hold_release,
    };

    // Overlay. The layer surface is destroyed before this returns, so the
    // blur fade starts cleanly; spawning happens only after return.
    match ui::shell::run_overlay(APP_ID, spec) {
        ui::OverlayOutcome::Dismissed => {}
        ui::OverlayOutcome::Selected { blade, block } => {
            let target = cfg
                .blades
                .get(blade)
                .and_then(|b| b.blocks.get(block))
                .unwrap_or_else(|| fail(1, "internal error: selection out of range"));
            match launch::launch_block(target) {
                Ok(line) => eprintln!("omafanu: {line}"),
                Err(e) => fail(1, e),
            }
        }
    }
}
