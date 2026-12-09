use omafanu::{config, geometry, hardening, launch, theme, ui};

const APP_ID: &str = "dev.omafanu.app";

fn fail(code: i32, msg: impl std::fmt::Display) -> ! {
    eprintln!("omafanu: {msg}");
    std::process::exit(code);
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
    let n_max = geometry::max_blades(&cfg.geometry);
    if cfg.blades.len() > n_max {
        fail(
            2,
            format!(
                "invalid config: blades: got {}, maximum is {n_max} (N_max)",
                cfg.blades.len()
            ),
        );
    }

    // Theme: data-only sync with overrides and contrast guard (§6).
    let palette = theme::resolve_palette(&cfg.theme);

    // Compositor: which monitor holds the cursor (§3). Matching happens in
    // logical space: the raw mode-pixel rect would misplace multi-monitor
    // and scaled setups.
    let (mons, cursor) =
        ui::fetch_compositor_state().unwrap_or_else(|e| fail(1, format!("compositor: {e}")));
    let flat: Vec<hardening::Monitor> = mons.iter().map(ui::logical_rect).collect();
    let index = ui::monitor_for_cursor(&flat, &cursor)
        .unwrap_or_else(|| fail(1, "cursor is on no known monitor"));
    let active = &mons[index];
    let logical = ui::to_logical_size(active);
    let cursor_logical = ui::to_logical_point(active, cursor.x, cursor.y);

    // Layout in the shifted frame (§5).
    let counts: Vec<usize> = cfg.blades.iter().map(|b| b.blocks.len()).collect();
    let layout = geometry::layout(&cfg.geometry, &counts, logical, cursor_logical)
        .unwrap_or_else(|e| fail(2, format!("invalid config: {e}")));
    let origin = (
        cursor_logical.0 + layout.origin_shift.0,
        cursor_logical.1 + layout.origin_shift.1,
    );
    let labels: Vec<Vec<String>> = cfg
        .blades
        .iter()
        .map(|b| b.blocks.iter().map(|block| block.label.clone()).collect())
        .collect();
    let hover_colors: Vec<String> = cfg
        .blades
        .iter()
        .map(|b| theme::apply_blade_override(&palette, b.color.as_deref()).blade_hover)
        .collect();
    let icons: Vec<Vec<Option<String>>> = cfg
        .blades
        .iter()
        .map(|b| b.blocks.iter().map(|block| block.icon.clone()).collect())
        .collect();
    let tags: Vec<Option<String>> = cfg.blades.iter().map(|b| b.tag.clone()).collect();
    let font_size = ui::label_font_size(geometry::base_length(cfg.geometry.base_size));
    let spec = ui::OverlaySpec::new(
        logical,
        origin,
        cursor_logical,
        cfg.geometry.inner_deadzone_px,
        font_size,
        layout,
        palette,
        labels,
        icons,
        tags,
        hover_colors,
    );

    // Overlay. The layer surface is destroyed before this returns, so the
    // blur fade starts cleanly; spawning happens only after return (§3, §7).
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
