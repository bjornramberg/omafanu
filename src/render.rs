//! Pie rendering: cairo sectors + pangocairo text. Pure drawing — the shell
//! (`ui`) owns all state (theme, config, animation) and passes an immutable
//! model per frame, so nothing here mutates anything.
//!
//! Conventions: angles in screen space (`y` down, 0° = +x, clockwise
//! positive), matching [`crate::geometry`]. All text stays upright: sectors
//! are drawn in place with arcs, never rotated.

use gtk4::cairo;

use crate::geometry::{gap_inset, sector_corner_radius, FanLayout};
use crate::theme::UiPalette;

/// One sector's content, flattened from config. Lifetimes borrow the shell's
/// per-run model (theme, config strings), which outlives every frame.
pub struct SectorItem<'a> {
    pub icon: Option<&'a str>,
    pub label: &'a str,
    pub desc: &'a str,
    pub badge: Option<&'a str>,
    pub accent: &'a str,
    /// Blade tag, shown once per blade (first sector only). `None` draws nothing.
    pub tag: Option<&'a str>,
}

/// Hub content: hovered/selected item, or empty when nothing is selected.
pub struct HubLook<'a> {
    pub title: &'a str,
    pub sub: &'a str,
}

/// One frame of the menu. `scales[i]` combines the open stagger and the hover
/// swell; `alpha` is the global open fade. The shell computes both.
pub struct MenuDraw<'a> {
    pub layout: &'a FanLayout,
    pub palette: &'a UiPalette,
    pub items: &'a [SectorItem<'a>],
    pub hub: &'a HubLook<'a>,
    pub sel: Option<usize>,
    pub alpha: f32,
    pub scales: &'a [f32],
    pub center: (f64, f64),
    pub hub_radius: f64,
    /// Cursor position in surface coords for the soft pointer glow.
    /// `None` disables it (e.g. before the first motion event).
    pub pointer: Option<(f64, f64)>,
}

/// Cached pango layouts for the fixed per-item strings, built once per
/// overlay run from the live cairo context (correct DPI/scale) and reused
/// every frame. Hub title/subtitle change with selection, so the shell builds
/// those two fresh per frame instead.
pub struct TextCache {
    pub labels: Vec<pango::Layout>,
    pub icons: Vec<Option<pango::Layout>>,
    pub badges: Vec<Option<pango::Layout>>,
}

fn make_layout(pctx: &pango::Context, text: &str, font: &str) -> pango::Layout {
    let layout = pango::Layout::new(pctx);
    layout.set_text(text);
    layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
    layout.set_alignment(pango::Alignment::Center);
    layout
}

/// Build per-item layouts from a live cairo context. Called once per overlay
/// run; the shell reuses the result for every frame.
pub fn build_texts(cr: &cairo::Context, items: &[SectorItem]) -> TextCache {
    let pctx = pangocairo::functions::create_context(cr);
    TextCache {
        labels: items
            .iter()
            .map(|it| make_layout(&pctx, it.label, "Sans 12"))
            .collect(),
        icons: items
            .iter()
            .map(|it| {
                it.icon
                    .map(|g| make_layout(&pctx, g, "CaskaydiaMono Nerd Font 18"))
            })
            .collect(),
        badges: items
            .iter()
            .map(|it| it.badge.map(|b| make_layout(&pctx, b, "Sans 9")))
            .collect(),
    }
}

/// Sector area-centroid radius: content balances across the wedge area.
fn centroid_radius(r0: f64, r1: f64, half_span: f64) -> f64 {
    if half_span <= 0.0 {
        return (r0 + r1) / 2.0;
    }
    (2.0 / 3.0) * (r1.powi(3) - r0.powi(3)) / (r1.powi(2) - r0.powi(2)) * half_span.sin()
        / half_span
}

/// Trace one rounded annular sector around `origin`: outer arc from
/// `[a0o, a1o]`, inner arc back from `[a1i, a0i]` (constant-width gap insets
/// differ per radius), with `c`-radius fillets at the four vertices.
#[allow(clippy::too_many_arguments)]
fn trace_sector(
    cr: &cairo::Context,
    origin: (f64, f64),
    r0: f64,
    r1: f64,
    a0o: f64,
    a1o: f64,
    a0i: f64,
    a1i: f64,
    c: f64,
) {
    use std::f64::consts::PI;
    let (ox, oy) = origin;
    let pt = |r: f64, a: f64| (ox + r * a.cos(), oy + r * a.sin());
    // Fillet around `center` from `from` to `to` (convex, traversal order).
    let fillet =
        |cr: &cairo::Context, center: (f64, f64), r: f64, from: (f64, f64), to: (f64, f64)| {
            let s = (from.1 - center.1).atan2(from.0 - center.0);
            let mut e = (to.1 - center.1).atan2(to.0 - center.0);
            while e <= s {
                e += 2.0 * PI;
            }
            cr.arc(center.0, center.1, r, s, e);
        };
    // Angular reach of a `c`-px fillet at each radius.
    let di = c / r0;
    let do_ = c / r1;
    let start = pt(r0 + c, a0i);
    cr.new_path();
    cr.move_to(start.0, start.1);
    // Inner-start -> outer-start along the a0 edge.
    let up = pt(r1 - c, a0o);
    cr.line_to(up.0, up.1);
    // Outer-start fillet: a0 edge -> outer arc.
    fillet(cr, pt(r1 - c, a0o + do_), c, up, pt(r1, a0o + do_));
    // Outer arc.
    cr.arc(ox, oy, r1, a0o + do_, a1o - do_);
    // Outer-end fillet: outer arc -> a1 edge.
    fillet(
        cr,
        pt(r1 - c, a1o - do_),
        c,
        pt(r1, a1o - do_),
        pt(r1 - c, a1o),
    );
    // a1 edge, inward.
    let down = pt(r0 + c, a1i);
    cr.line_to(down.0, down.1);
    // Inner-end fillet: a1 edge -> inner arc.
    fillet(cr, pt(r0 + c, a1i - di), c, down, pt(r0, a1i - di));
    // Inner arc back.
    cr.arc_negative(ox, oy, r0, a1i - di, a0i + di);
    // Inner-start fillet: inner arc -> a0 edge.
    fillet(cr, pt(r0 + c, a0i + di), c, pt(r0, a0i + di), start);
    cr.close_path();
}

/// Parse `#rrggbb` with alpha; invalid falls back to opaque gray.
fn rgba(hex: &str, alpha: f64) -> (f64, f64, f64, f64) {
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

fn pango_layout(pctx: &pango::Context, text: &str, font: &str) -> pango::Layout {
    let layout = pango::Layout::new(pctx);
    layout.set_text(text);
    layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
    layout.set_alignment(pango::Alignment::Center);
    layout
}

fn show_centered(cr: &cairo::Context, layout: &pango::Layout, x: f64, y: f64) {
    let (w, h) = layout.pixel_size();
    cr.move_to(x - f64::from(w) / 2.0, y - f64::from(h) / 2.0);
    pangocairo::functions::show_layout(cr, layout);
}

/// Draw one frame. Needs a display for pixels but no GTK widgets.
pub fn draw_menu(cr: &cairo::Context, spec: &MenuDraw, texts: &TextCache) {
    if spec.alpha <= 0.0 {
        return;
    }
    let a = f64::from(spec.alpha);
    let n = spec.layout.blades.len() as f64;
    if n == 0.0 {
        return;
    }
    let slot = 2.0 * std::f64::consts::PI / n;
    let half = slot / 2.0;
    let (ox, oy) = spec.center;
    let r_in = spec.layout.r_inner;
    let r_out = spec.layout.r_outer;
    let ai = gap_inset(spec.layout.gap_px, r_in);
    let ao = gap_inset(spec.layout.gap_px, r_out);
    let c = sector_corner_radius(r_in, r_out, slot);
    let pal = spec.palette;
    let pctx = pangocairo::functions::create_context(cr);

    for (i, blade) in spec.layout.blades.iter().enumerate() {
        let Some(item) = spec.items.get(i) else {
            continue;
        };
        let scale = spec.scales.get(i).copied().unwrap_or(1.0) as f64;
        let hovered = spec.sel == Some(i);
        let ctr = centroid_radius(r_in, r_out, half);
        let (px, py) = (
            ox + ctr * blade.center_angle.cos(),
            oy + ctr * blade.center_angle.sin(),
        );

        let _ = cr.save();
        // Scale around the sector centroid (open stagger + hover swell).
        cr.translate(px, py);
        cr.scale(scale, scale);
        cr.translate(-px, -py);

        let a0 = blade.center_angle - half;
        let a1 = blade.center_angle + half;
        trace_sector(
            cr,
            (ox, oy),
            r_in,
            r_out,
            a0 + ao,
            a1 - ao,
            a0 + ai,
            a1 - ai,
            c,
        );
        // Base fill for every sector; hover adds an accent wash on top.
        let (r, g, b, _) = rgba(&pal.bg, 1.0);
        cr.set_source_rgba(r, g, b, 0.8 * a);
        let _ = cr.fill_preserve();
        if hovered {
            // Soft hover: accent wash plus a 1.5px accent outline.
            let (ar, ag, ab, _) = rgba(item.accent, 1.0);
            cr.set_source_rgba(ar, ag, ab, 0.25 * a);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(ar, ag, ab, a);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        } else {
            let (lr, lg, lb, _) = rgba(&pal.fg, 1.0);
            cr.set_source_rgba(lr, lg, lb, 0.22 * a);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
        // 1px inner highlight along the radially outward edge, inset 2px.
        cr.new_path();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.10 * a);
        cr.set_line_width(1.0);
        cr.arc(ox, oy, r_out - 2.0, a0 + ao, a1 - ao);
        let _ = cr.stroke();

        // Content: icon over label, upright, clipped to the sector.
        let has_text = item.icon.map(|s| !s.trim().is_empty()).unwrap_or(false)
            || !item.label.trim().is_empty();
        if has_text {
            trace_sector(
                cr,
                (ox, oy),
                r_in,
                r_out,
                a0 + ao,
                a1 - ao,
                a0 + ai,
                a1 - ai,
                c,
            );
            cr.clip();
            let rmid = (r_in + r_out) / 2.0;
            let (mx, my) = (
                ox + rmid * blade.center_angle.cos(),
                oy + rmid * blade.center_angle.sin(),
            );
            let (tr, tg, tb) = if hovered {
                // Full fg on hover/selection; muted tone otherwise.
                let (r, g, b, _) = rgba(&pal.fg, 1.0);
                (r, g, b)
            } else {
                let (r, g, b, _) = rgba(&pal.muted, 1.0);
                (r, g, b)
            };
            cr.set_source_rgba(tr, tg, tb, a);
            let gap = 4.0;
            match (
                item.icon.filter(|s| !s.trim().is_empty()),
                texts.icons.get(i).and_then(|o| o.as_ref()),
                texts.labels.get(i),
            ) {
                (Some(_), Some(icon), Some(label)) => {
                    let (iw, ih) = icon.pixel_size();
                    let (lw, lh) = label.pixel_size();
                    let total = f64::from(ih + lh) + gap;
                    let top = my - total / 2.0;
                    show_centered(cr, icon, mx, top + f64::from(ih) / 2.0);
                    show_centered(
                        cr,
                        label,
                        mx,
                        top + f64::from(ih) + gap + f64::from(lh) / 2.0,
                    );
                    let _ = (iw, lw);
                }
                _ => {
                    if let Some(label) = texts.labels.get(i) {
                        show_centered(cr, label, mx, my);
                    }
                }
            }
        }
        // Number badge near the outer edge.
        if let (Some(_), Some(badge)) = (item.badge, texts.badges.get(i).and_then(|o| o.as_ref())) {
            let (mr, mg, mb, _) = rgba(&pal.muted, 1.0);
            cr.set_source_rgba(mr, mg, mb, 0.9 * a);
            let br = r_out - 16.0;
            show_centered(
                cr,
                badge,
                ox + br * blade.center_angle.cos(),
                oy + br * blade.center_angle.sin(),
            );
        }
        // Blade tag: 9px uppercase at 0.45 fg, just outside the hub.
        if let Some(tag) = item.tag.filter(|s| !s.trim().is_empty()) {
            let upper = tag.to_uppercase();
            let layout = pango_layout(&pctx, &upper, "Sans 9");
            let (mr, mg, mb, _) = rgba(&pal.fg, 1.0);
            cr.set_source_rgba(mr, mg, mb, 0.45 * a);
            let r_tag = spec.hub_radius + 8.0;
            show_centered(
                cr,
                &layout,
                ox + r_tag * blade.center_angle.cos(),
                oy + r_tag * blade.center_angle.sin(),
            );
        }
        cr.restore().unwrap_or_default();
    }

    // Soft pointer glow: accent halo following the cursor.
    if let Some((px, py)) = spec.pointer {
        let (gr, gg, gb, _) = rgba(&pal.accent, 1.0);
        let glow = cairo::RadialGradient::new(px, py, 0.0, px, py, 90.0);
        glow.add_color_stop_rgba(0.0, gr, gg, gb, 0.14 * a);
        glow.add_color_stop_rgba(1.0, gr, gg, gb, 0.0);
        let _ = cr.set_source(&glow);
        cr.new_path();
        cr.arc(px, py, 90.0, 0.0, 2.0 * std::f64::consts::PI);
        let _ = cr.fill();
    }

    // Hub: filled circle + 1px stroke; title + sub, ellipsized to hub width.
    let r_hub = spec.hub_radius;
    cr.new_path();
    let (hbr, hbg, hbb, _) = rgba(&pal.bg, 1.0);
    cr.set_source_rgba(hbr, hbg, hbb, 0.9 * a);
    cr.arc(ox, oy, r_hub, 0.0, 2.0 * std::f64::consts::PI);
    let _ = cr.fill_preserve();
    let (hor, hog, hob, _) = rgba(&pal.border, 1.0);
    cr.set_source_rgba(hor, hog, hob, a);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    if !spec.hub.title.trim().is_empty() {
        let pctx = pangocairo::functions::create_context(cr);
        let title = pango::Layout::new(&pctx);
        title.set_text(spec.hub.title);
        title.set_font_description(Some(&pango::FontDescription::from_string(
            "Sans Semibold 15",
        )));
        title.set_alignment(pango::Alignment::Center);
        title.set_width(((2.0 * r_hub - 16.0) * f64::from(pango::SCALE)) as i32);
        title.set_ellipsize(pango::EllipsizeMode::End);
        let (tr, tg, tb, _) = rgba(&pal.fg, 1.0);
        cr.set_source_rgba(tr, tg, tb, a);
        let (tw, th) = title.pixel_size();
        let sub_h = if spec.hub.sub.trim().is_empty() {
            0
        } else {
            16
        };
        let top = oy - (f64::from(th) + sub_h as f64) / 2.0;
        cr.move_to(ox - f64::from(tw) / 2.0, top);
        pangocairo::functions::show_layout(cr, &title);
        if !spec.hub.sub.trim().is_empty() {
            let sub = pango::Layout::new(&pctx);
            sub.set_text(spec.hub.sub);
            sub.set_font_description(Some(&pango::FontDescription::from_string("Sans 11")));
            sub.set_alignment(pango::Alignment::Center);
            sub.set_width(((2.0 * r_hub - 16.0) * f64::from(pango::SCALE)) as i32);
            sub.set_ellipsize(pango::EllipsizeMode::End);
            let (mr, mg, mb, _) = rgba(&pal.muted, 1.0);
            cr.set_source_rgba(mr, mg, mb, a);
            let (sw, _) = sub.pixel_size();
            cr.move_to(ox - f64::from(sw) / 2.0, top + f64::from(th) + 2.0);
            pangocairo::functions::show_layout(cr, &sub);
        }
    } else {
        // Idle hub: center dot.
        let (fr, fg, fb, _) = rgba(&pal.fg, 1.0);
        cr.set_source_rgba(fr, fg, fb, 0.5 * a);
        cr.new_path();
        cr.arc(ox, oy, 3.0, 0.0, 2.0 * std::f64::consts::PI);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> UiPalette {
        UiPalette {
            bg: "#1b1b25".to_string(),
            fg: "#ffffff".to_string(),
            accent: "#2f6feb".to_string(),
            muted: "#3a3a48".to_string(),
            border: "#3a3a48".to_string(),
        }
    }

    /// Pixel at (x, y) as (r, g, b, a). ARGB32 is native-endian (BGRA on LE).
    fn sample(surface: &mut cairo::ImageSurface, x: i32, y: i32) -> (u8, u8, u8, u8) {
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let i = y as usize * stride + x as usize * 4;
        (data[i + 2], data[i + 1], data[i], data[i + 3])
    }

    fn draw_n3(sel: Option<usize>, alpha: f32) -> cairo::ImageSurface {
        let geo = crate::config::GeometryConfig::default();
        let layout = crate::geometry::layout(&geo, 3, (480.0, 360.0), (240.0, 180.0)).unwrap();
        let pal = palette();
        let items = [
            SectorItem {
                icon: None,
                label: "A",
                desc: "run a",
                badge: Some("1"),
                accent: pal.accent.as_str(),
                tag: None,
            },
            SectorItem {
                icon: None,
                label: "B",
                desc: "run b",
                badge: Some("2"),
                accent: pal.accent.as_str(),
                tag: None,
            },
            SectorItem {
                icon: None,
                label: "C",
                desc: "run c",
                badge: Some("3"),
                accent: pal.accent.as_str(),
                tag: Some("demo"),
            },
        ];
        let hub = HubLook { title: "", sub: "" };
        let scales = [1.0f32; 3];
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, 480, 360).expect("image surface");
        let cr = cairo::Context::new(&surface).expect("cairo context");
        let texts = build_texts(&cr, &items);
        draw_menu(
            &cr,
            &MenuDraw {
                layout: &layout,
                palette: &pal,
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
        assert!(surface.status().is_ok());
        surface
    }

    #[test]
    fn centroid_stays_inside_sector() {
        let r = centroid_radius(70.0, 200.0, std::f64::consts::PI / 6.0);
        assert!(r > 70.0 && r < 200.0);
        // Degenerate span falls back to mid-radius.
        assert_eq!(centroid_radius(70.0, 200.0, 0.0), 135.0);
    }

    #[test]
    fn sector_fill_matches_theme() {
        // Sector 0 points straight up; sample a quarter-span off center so
        // the centered label never lands under the probe.
        let mut surface = draw_n3(None, 1.0);
        let (r, g, b, a) = sample(&mut surface, 307, 63);
        // bg #1b1b25 at 0.8 over transparent black, plus a touch of gradient.
        assert!((r as i16 - 26).abs() <= 8, "r={r}");
        assert!((g as i16 - 26).abs() <= 8, "g={g}");
        assert!((b as i16 - 34).abs() <= 8, "b={b}");
        assert!((a as i16 - 204).abs() <= 2, "a={a}");
    }

    #[test]
    fn hover_tints_toward_accent() {
        let mut plain = draw_n3(None, 1.0);
        let base = sample(&mut plain, 307, 63);
        let mut hovered = draw_n3(Some(0), 1.0);
        let hov = sample(&mut hovered, 307, 63);
        // Accent wash moves the pixel toward the accent (#2f6feb) without
        // going fully opaque; unhovered sectors stay identical.
        assert_ne!(base, hov);
        assert!(
            hov.0 > base.0,
            "r should rise toward accent: {base:?} -> {hov:?}"
        );
        assert!(
            hov.2 > base.2,
            "b should rise toward accent: {base:?} -> {hov:?}"
        );
        // Wash composites over the 0.8 base: 1-(1-0.8)*(1-0.25) = 0.85.
        assert!((hov.3 as i16 - 217).abs() <= 2, "wash alpha ~0.85: {hov:?}");
    }

    #[test]
    fn pointer_glow_lights_its_spot() {
        let geo = crate::config::GeometryConfig::default();
        let layout = crate::geometry::layout(&geo, 3, (480.0, 360.0), (240.0, 180.0)).unwrap();
        let pal = palette();
        let items = [
            SectorItem {
                icon: None,
                label: "A",
                desc: "a",
                badge: None,
                accent: &pal.accent,
                tag: None,
            },
            SectorItem {
                icon: None,
                label: "B",
                desc: "b",
                badge: None,
                accent: &pal.accent,
                tag: None,
            },
            SectorItem {
                icon: None,
                label: "C",
                desc: "c",
                badge: None,
                accent: &pal.accent,
                tag: None,
            },
        ];
        let hub = HubLook { title: "", sub: "" };
        let scales = [1.0f32; 3];
        let shot = |pointer: Option<(f64, f64)>| {
            let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 480, 360)
                .expect("image surface");
            {
                let cr = cairo::Context::new(&surface).unwrap();
                let texts = build_texts(&cr, &items);
                draw_menu(
                    &cr,
                    &MenuDraw {
                        layout: &layout,
                        palette: &pal,
                        items: &items,
                        hub: &hub,
                        sel: None,
                        alpha: 1.0,
                        scales: &scales,
                        center: (240.0, 180.0),
                        hub_radius: 58.0,
                        pointer,
                    },
                    &texts,
                );
                assert!(surface.status().is_ok());
            }
            // Probe inside sector 1, away from text and borders.
            sample(&mut surface, 330, 200)
        };
        let plain = shot(None);
        let lit = shot(Some((330.0, 200.0)));
        assert_ne!(plain, lit, "glow must change the pixel under the cursor");
        assert!(lit.0 >= plain.0 && lit.1 >= plain.1 && lit.2 >= plain.2);
    }
}
