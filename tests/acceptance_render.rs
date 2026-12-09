//! Acceptance renders: pie with 3/6/9 items on dark + light palettes.
//! Headless (Cairo image backend) so it runs anywhere, including CI.
//! Writes PNGs to /tmp for human inspection and asserts paint coverage.

use gtk4::cairo;
use omafanu::{config, geometry, render, theme};

fn dark_palette() -> theme::UiPalette {
    // Real active Omarchy theme when present, builtin fallback otherwise.
    let resolved = theme::resolve_palette(&config::ThemeConfig::default());
    theme::ui_palette(&resolved)
}

fn light_palette() -> theme::UiPalette {
    theme::UiPalette {
        bg: "#f2f2f0".to_string(),
        fg: "#1a1a1c".to_string(),
        accent: "#2f6feb".to_string(),
        muted: "#6e6e73".to_string(),
        border: "#c9c9ce".to_string(),
    }
}

fn sample(surface: &mut cairo::ImageSurface, x: i32, y: i32) -> (u8, u8, u8, u8) {
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let i = y as usize * stride + x as usize * 4;
    (data[i + 2], data[i + 1], data[i], data[i + 3])
}

fn render_fixture(n: usize, pal: &theme::UiPalette, sel: Option<usize>) -> cairo::ImageSurface {
    let geo = omafanu::config::GeometryConfig::default();
    let layout = geometry::layout(&geo, n, (640.0, 640.0), (320.0, 320.0)).unwrap();
    assert!(layout.origin_shift == (0.0, 0.0));
    let labels: Vec<String> = (0..n).map(|i| format!("Item {i}")).collect();
    let descs: Vec<String> = (0..n).map(|i| format!("does thing {i}")).collect();
    let badges: Vec<String> = (0..n)
        .map(|i| ((i % 9) as u8 + b'1') as char)
        .map(|c| c.to_string())
        .collect();
    let icons: Vec<Option<String>> = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                Some("★".to_string())
            } else {
                None
            }
        })
        .collect();
    let items: Vec<render::SectorItem> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| render::SectorItem {
            icon: icons[i].as_deref(),
            label,
            desc: &descs[i],
            badge: Some(badges[i].as_str()),
            accent: &pal.accent,
            tag: if i == 0 { Some("demo") } else { None },
        })
        .collect();
    let hub_title = sel.map(|i| labels[i].as_str()).unwrap_or("");
    let hub_desc = sel.map(|i| descs[i].as_str()).unwrap_or("");
    let hub = render::HubLook {
        title: hub_title,
        sub: hub_desc,
    };
    let scales = vec![1.0f32; n];
    let surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, 640, 640).expect("image surface");
    let cr = cairo::Context::new(&surface).expect("cairo context");
    let texts = render::build_texts(&cr, &items);
    render::draw_menu(
        &cr,
        &render::MenuDraw {
            layout: &layout,
            palette: pal,
            items: &items,
            hub: &hub,
            sel,
            alpha: 1.0,
            scales: &scales,
            center: (320.0, 320.0),
            hub_radius: geometry::hub_radius(layout.r_inner, 28.0),
            pointer: None,
        },
        &texts,
    );
    assert!(surface.status().is_ok());
    surface
}

#[test]
fn acceptance_renders_three_six_nine_dark_and_light() {
    for (name, pal) in [("dark", dark_palette()), ("light", light_palette())] {
        for n in [3usize, 6, 9] {
            let mut plain = render_fixture(n, &pal, None);
            let mut hovered = render_fixture(n, &pal, Some(0));
            // Sector 0 points straight up; probe a quarter-span off center so
            // the centered label never lands under the probe.
            let layout = geometry::layout(
                &omafanu::config::GeometryConfig::default(),
                n,
                (640.0, 640.0),
                (320.0, 320.0),
            )
            .unwrap();
            let half = std::f64::consts::PI / n as f64;
            let ang = -std::f64::consts::PI / 2.0 + half / 2.0;
            let rmid = (layout.r_inner + layout.r_outer) / 2.0;
            let (x, y) = (
                (320.0 + rmid * ang.cos()) as i32,
                (320.0 + rmid * ang.sin()) as i32,
            );
            let (_, _, _, a) = sample(&mut plain, x, y);
            assert!(a >= 190, "{name} n={n}: sector not painted (alpha {a})");
            // Hover repaints the sector.
            assert_ne!(
                sample(&mut plain, x, y),
                sample(&mut hovered, x, y),
                "{name} n={n}: hover invisible"
            );
            let path = format!("/tmp/omafanu-accept-{name}-{n}.png");
            let mut file = std::fs::File::create(&path).expect("write png");
            hovered.write_to_png(&mut file).expect("encode png");
            assert!(std::fs::metadata(&path).unwrap().len() > 10_000);
        }
    }
}
