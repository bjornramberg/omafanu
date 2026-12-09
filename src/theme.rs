//! Gate 4 — Omarchy theme adapter (§6). Owner: theme lane.
//!
//! Palette resolution is data-only: theme files are read as TOML, CSS or
//! plain config text. Nothing from the active theme is sourced, executed or
//! passed to a shell.
//!
//! Precedence (§6): built-in fallback → active Omarchy theme → non-null
//! `theme.*` overrides → per-blade color. A WCAG contrast guard keeps block
//! labels readable after hover colors change.

#![allow(dead_code)]

use crate::config::ThemeConfig;
use std::fs;
use std::path::{Path, PathBuf};

/// Default scrim opacity used by the built-in palette and by scrims derived
/// from a theme background. Omarchy's generated `shell.toml` currently uses
/// `0.5`; a `[menu].scrim-alpha` value replaces this when present.
pub const DEFAULT_SCRIM_ALPHA: f32 = 0.5;

/// Resolved palette. Every color value is a canonical `#rrggbb` string;
/// `scrim_alpha` is the opacity the overlay layer should apply to `scrim`.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    pub scrim: String,
    /// Clamped to `0.0..=1.0`; `DEFAULT_SCRIM_ALPHA` unless the theme's
    /// generated `shell.toml` supplies `[menu].scrim-alpha`.
    pub scrim_alpha: f32,
    pub blade_bg: String,
    pub blade_hover: String,
    pub blade_fg: String,
    pub blade_border: String,
}

impl Default for Palette {
    fn default() -> Self {
        builtin_fallback()
    }
}

/// Palette used when no usable theme data exists. The hover/foreground pair
/// already satisfies the contrast guard.
pub fn builtin_fallback() -> Palette {
    Palette {
        scrim: "#0a0a0f".to_string(),
        scrim_alpha: DEFAULT_SCRIM_ALPHA,
        blade_bg: "#1b1b25".to_string(),
        blade_hover: "#2f6feb".to_string(),
        blade_fg: "#ffffff".to_string(),
        blade_border: "#3a3a48".to_string(),
    }
}

/// Strict hex parser: accepts exactly `#rgb` or `#rrggbb`. Anything else
/// (alpha, four/eight digits, whitespace, names) returns `None`.
pub fn parse_hex_color(value: &str) -> Option<[u8; 3]> {
    let digits = value.strip_prefix('#')?;
    let nibble = |byte: u8| -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    };

    match digits.len() {
        3 => {
            let bytes = digits.as_bytes();
            let r = nibble(bytes[0])?;
            let g = nibble(bytes[1])?;
            let b = nibble(bytes[2])?;
            Some([r * 17, g * 17, b * 17])
        }
        6 => {
            let bytes = digits.as_bytes();
            let mut rgb = [0u8; 3];
            for (i, channel) in rgb.iter_mut().enumerate() {
                *channel = nibble(bytes[i * 2])? * 16 + nibble(bytes[i * 2 + 1])?;
            }
            Some(rgb)
        }
        _ => None,
    }
}

/// Expand and lowercase a valid color so `Palette` values are always
/// canonical `#rrggbb`.
fn normalize_hex(value: &str) -> Option<String> {
    parse_hex_color(value).map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Strict form required inside theme files: exactly one six-digit hex token
/// (`^#[0-9A-Fa-f]{6}$`). Gradients such as `"#111111 #222222 35deg"` and
/// shorthand `#rgb` values are rejected.
fn parse_hex6_color(value: &str) -> Option<[u8; 3]> {
    if value.len() != 7 {
        return None;
    }
    parse_hex_color(value)
}

/// Expand and lowercase a strict six-digit theme color.
fn normalize_hex6(value: &str) -> Option<String> {
    parse_hex6_color(value).map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Resolve the active Omarchy theme directory.
///
/// Omarchy 4.6/quattro generates a real directory at
/// `$XDG_STATE_HOME/omarchy/current/theme` (default
/// `~/.local/state/omarchy/current/theme`). Older installs used
/// `~/.config/omarchy/current/theme`, usually as a symlink; that legacy
/// location is consulted only when the state-home theme is absent.
pub fn active_theme_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let xdg_state = std::env::var("XDG_STATE_HOME").unwrap_or_default();
    active_theme_dir_with(&home, &xdg_state)
}

/// Testable theme lookup with injected `$HOME` and `$XDG_STATE_HOME` values.
/// An empty `xdg_state` means the XDG default: `$HOME/.local/state`.
///
/// `Path::is_dir` follows symlinks, so the legacy symlink shape still works.
/// Missing or broken paths yield `None` and the caller falls back.
pub fn active_theme_dir_with(home: &str, xdg_state: &str) -> Option<PathBuf> {
    let home = Path::new(home);
    let state_home = if xdg_state.trim().is_empty() {
        home.join(".local").join("state")
    } else {
        PathBuf::from(xdg_state)
    };

    let state_theme = state_home.join("omarchy").join("current").join("theme");
    if state_theme.is_dir() {
        return Some(state_theme);
    }

    let legacy_theme = home
        .join(".config")
        .join("omarchy")
        .join("current")
        .join("theme");
    legacy_theme.is_dir().then_some(legacy_theme)
}

/// Palette roles extracted from one theme directory. Fields stay optional:
/// the active theme may only define a subset, and resolution then keeps the
/// next-lower layer for missing roles.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawPalette {
    pub bg: Option<String>,
    pub fg: Option<String>,
    pub accent: Option<String>,
    pub border: Option<String>,
}

// Canonical Omarchy 4.6 keys come first; older aliases remain as fallbacks.
const BG_KEYS: &[&str] = &["background", "bg", "surface", "base"];
const FG_KEYS: &[&str] = &["foreground", "fg", "text"];
const ACCENT_KEYS: &[&str] = &["accent", "primary", "active", "hover"];
const BORDER_KEYS: &[&str] = &["muted", "dark_foreground", "border", "overlay", "inactive"];

/// Read a theme directory's static palette data.
///
/// 1. `colors.toml`: parse as a generic TOML table, walk every string value,
///    keep only strict single six-digit hex colors, and pick each role by
///    lowercased leaf-key priority (see `*_KEYS`). Canonical mapping is
///    `background`, `foreground`, `accent`, and `muted` (falling back to
///    `dark_foreground`). Gradients are skipped. Only the first value for a
///    winning key is used.
/// 2. If `colors.toml` is absent or unparseable, scan top-level `*.css` and
///    `*.conf` files for `#rrggbb` tokens. Files are visited in sorted path
///    order and tokens in file order; the first three distinct tokens fill
///    `accent`, `bg`, `fg` respectively (border stays unset). This ordering
///    is documented because generic stylesheets have no role names.
///
/// Scrim data comes from generated `shell.toml` during resolution, not from
/// this color role extractor.
///
/// Returns `None` when neither source yields usable data.
pub fn load_omarchy_palette(dir: &Path) -> Option<RawPalette> {
    match read_colors_toml(dir) {
        Some(raw) => Some(raw),
        None => scan_static_files(dir),
    }
}

fn read_colors_toml(dir: &Path) -> Option<RawPalette> {
    let source = fs::read_to_string(dir.join("colors.toml")).ok()?;
    let table: toml::Table = toml::from_str(&source).ok()?;

    let mut entries = Vec::new();
    for (key, value) in &table {
        collect_hex_entries(value, Some(key), &mut entries);
    }

    Some(RawPalette {
        bg: pick_role(&entries, BG_KEYS),
        fg: pick_role(&entries, FG_KEYS),
        accent: pick_role(&entries, ACCENT_KEYS),
        border: pick_role(&entries, BORDER_KEYS),
    })
}

fn collect_hex_entries(
    value: &toml::Value,
    key: Option<&str>,
    entries: &mut Vec<(String, String)>,
) {
    match value {
        toml::Value::String(source) => {
            if parse_hex6_color(source).is_some() {
                let key = key.unwrap_or_default().to_ascii_lowercase();
                entries.push((key, source.clone()));
            }
        }
        toml::Value::Table(table) => {
            for (child_key, child) in table {
                collect_hex_entries(child, Some(child_key), entries);
            }
        }
        toml::Value::Array(items) => {
            for item in items {
                collect_hex_entries(item, key, entries);
            }
        }
        _ => {}
    }
}

fn pick_role(entries: &[(String, String)], priority: &[&str]) -> Option<String> {
    priority.iter().find_map(|wanted| {
        entries
            .iter()
            .find(|(key, _)| key.as_str() == *wanted)
            .map(|(_, value)| value.clone())
    })
}

fn scan_static_files(dir: &Path) -> Option<RawPalette> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && has_static_extension(path))
        .collect();
    files.sort();

    let mut tokens: Vec<String> = Vec::new();
    for file in files {
        let Ok(source) = fs::read_to_string(&file) else {
            continue;
        };
        for token in hex_tokens(&source) {
            if !tokens.iter().any(|seen| seen == token) {
                tokens.push(token.to_string());
            }
        }
    }

    if tokens.is_empty() {
        return None;
    }

    Some(RawPalette {
        accent: tokens.first().cloned(),
        bg: tokens.get(1).cloned(),
        fg: tokens.get(2).cloned(),
        border: None,
    })
}

fn has_static_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("css") || ext.eq_ignore_ascii_case("conf"))
}

/// Scrim data from Omarchy's generated `shell.toml`.
#[derive(Debug, Clone, PartialEq)]
struct ShellScrim {
    color: String,
    alpha: f32,
}

/// Prefer the generated scrim (`[menu].scrim`, plus optional `scrim-alpha`)
/// when it parses as one strict six-digit hex color. Alpha is clamped to
/// `0.0..=1.0`; invalid or missing alpha falls back to `DEFAULT_SCRIM_ALPHA`.
fn load_shell_scrim(dir: &Path) -> Option<ShellScrim> {
    let source = fs::read_to_string(dir.join("shell.toml")).ok()?;
    let table: toml::Table = toml::from_str(&source).ok()?;
    let menu = table.get("menu")?.as_table()?;
    let color = menu.get("scrim")?.as_str().and_then(normalize_hex6)?;
    let alpha = menu
        .get("scrim-alpha")
        .or_else(|| menu.get("scrim_alpha"))
        .and_then(alpha_value)
        .unwrap_or(DEFAULT_SCRIM_ALPHA)
        .clamp(0.0, 1.0);
    Some(ShellScrim { color, alpha })
}

fn alpha_value(value: &toml::Value) -> Option<f32> {
    let alpha = match value {
        toml::Value::Float(alpha) => *alpha as f32,
        toml::Value::Integer(alpha) => *alpha as f32,
        toml::Value::String(alpha) => alpha.trim().parse::<f32>().ok()?,
        _ => return None,
    };
    alpha.is_finite().then_some(alpha)
}

/// Extract six-digit hex tokens with ASCII token boundaries, so `#12345678`
/// and strings embedded in longer hex runs do not produce false matches.
fn hex_tokens(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i + 7 <= bytes.len() {
        if bytes[i] == b'#' && bytes[i + 1..i + 7].iter().all(u8::is_ascii_hexdigit) {
            let before_is_hex = i > 0 && bytes[i - 1].is_ascii_hexdigit();
            let after_is_hex = bytes.get(i + 7).is_some_and(u8::is_ascii_hexdigit);
            if !before_is_hex && !after_is_hex {
                tokens.push(&source[i..i + 7]);
                i += 7;
                continue;
            }
        }
        i += 1;
    }
    tokens
}

/// Resolve the effective palette using the real active Omarchy theme.
pub fn resolve_palette(overrides: &ThemeConfig) -> Palette {
    let theme_dir = if overrides.omarchy_sync {
        active_theme_dir()
    } else {
        None
    };
    resolve_palette_with_theme(overrides, theme_dir.as_deref())
}

/// Core resolution with an injected theme directory. `omarchy_sync` still
/// gates whether `theme_dir` is consulted; tests use this to avoid touching
/// the real `~/.config` or `~/.local/state`.
fn resolve_palette_with_theme(overrides: &ThemeConfig, theme_dir: Option<&Path>) -> Palette {
    let mut palette = builtin_fallback();

    if overrides.omarchy_sync {
        if let Some(dir) = theme_dir {
            if let Some(raw) = load_omarchy_palette(dir) {
                apply_raw_palette(&mut palette, &raw);
            }
            // Generated scrim wins over the background-derived fallback.
            if let Some(scrim) = load_shell_scrim(dir) {
                palette.scrim = scrim.color;
                palette.scrim_alpha = scrim.alpha;
            }
        }
    }

    // A color override does not change the theme's scrim opacity.
    apply_override(&mut palette.scrim, overrides.scrim.as_deref());
    apply_override(&mut palette.blade_bg, overrides.blade_bg.as_deref());
    apply_override(&mut palette.blade_hover, overrides.blade_hover.as_deref());
    apply_override(&mut palette.blade_fg, overrides.blade_fg.as_deref());
    apply_override(&mut palette.blade_border, overrides.blade_border.as_deref());

    enforce_contrast(&mut palette);
    palette
}

fn apply_raw_palette(palette: &mut Palette, raw: &RawPalette) {
    if let Some(bg) = raw.bg.as_deref().and_then(normalize_hex6) {
        palette.scrim = derive_scrim(&bg);
        palette.scrim_alpha = DEFAULT_SCRIM_ALPHA;
        palette.blade_bg = bg;
    }
    if let Some(fg) = raw.fg.as_deref().and_then(normalize_hex6) {
        palette.blade_fg = fg;
    }
    if let Some(accent) = raw.accent.as_deref().and_then(normalize_hex6) {
        palette.blade_hover = accent;
    }
    if let Some(border) = raw.border.as_deref().and_then(normalize_hex6) {
        palette.blade_border = border;
    }
}

/// Dark tint derived from the theme background (30% brightness), used when
/// generated `shell.toml` has no parseable scrim. The palette format is
/// opaque hex, so translucency is applied by the overlay layer using
/// `scrim_alpha` (`DEFAULT_SCRIM_ALPHA` for this derived case).
fn derive_scrim(bg: &str) -> String {
    match parse_hex_color(bg) {
        Some([r, g, b]) => {
            let dim = |channel: u8| (u16::from(channel) * 30 / 100) as u8;
            format!("#{:02x}{:02x}{:02x}", dim(r), dim(g), dim(b))
        }
        None => builtin_fallback().scrim,
    }
}

/// A non-null override only replaces the lower layer when it is strict hex;
/// invalid values are ignored so resolution keeps the previous color.
fn apply_override(target: &mut String, value: Option<&str>) {
    if let Some(color) = value.and_then(normalize_hex) {
        *target = color;
    }
}

/// Apply a per-blade color on top of an already resolved palette and re-run
/// the contrast guard. `None` or invalid hex leaves the palette untouched.
pub fn apply_blade_override(palette: &Palette, color: Option<&str>) -> Palette {
    let mut resolved = palette.clone();
    if let Some(hover) = color.and_then(normalize_hex) {
        resolved.blade_hover = hover;
        enforce_contrast(&mut resolved);
    }
    resolved
}

/// Flat five-role palette for the pie UI, mapped from a resolved [`Palette`]:
/// `bg` ← surface, `fg` ← primary text, `accent` ← hover/selection,
/// `muted` ← secondary text, `border` ← hairlines. `muted` and `border`
/// share the theme's muted tone by design (it is the border role).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPalette {
    pub bg: String,
    pub fg: String,
    pub accent: String,
    pub muted: String,
    pub border: String,
}

/// Map a resolved theme palette onto the flat UI roles.
pub fn ui_palette(palette: &Palette) -> UiPalette {
    UiPalette {
        bg: palette.blade_bg.clone(),
        fg: palette.blade_fg.clone(),
        accent: palette.blade_hover.clone(),
        muted: palette.blade_border.clone(),
        border: palette.blade_border.clone(),
    }
}

/// If hover text contrast is below WCAG 3.0, choose whichever of the theme
/// light/dark label colors reads best.
fn enforce_contrast(palette: &mut Palette) {
    let Some(hover) = parse_hex_color(&palette.blade_hover) else {
        return;
    };
    if let Some(fg) = parse_hex_color(&palette.blade_fg) {
        if contrast_ratio(hover, fg) >= 3.0 {
            return;
        }
    }

    let light = [0xff, 0xff, 0xff];
    let dark = [0x12, 0x12, 0x12];
    palette.blade_fg = if contrast_ratio(hover, light) >= contrast_ratio(hover, dark) {
        "#ffffff".to_string()
    } else {
        "#121212".to_string()
    };
}

/// WCAG 2.x relative-luminance contrast ratio.
fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

fn relative_luminance([r, g, b]: [u8; 3]) -> f64 {
    fn linearize(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempHome {
        path: PathBuf,
    }

    impl TempHome {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock before unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "omafanu-theme-{}-{tag}-{nanos}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create unique temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, name: &str, contents: &str) {
            fs::write(self.path.join(name), contents).expect("write temp theme file");
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn colors_toml(bg: &str, fg: &str, accent: &str, muted: &str) -> String {
        format!(
            "background = \"{bg}\"\nforeground = \"{fg}\"\naccent = \"{accent}\"\nmuted = \"{muted}\"\n"
        )
    }

    #[test]
    fn switching_colors_toml_changes_resolved_colors_without_config_edits() {
        let dir = TempHome::new("switch");
        dir.write(
            "colors.toml",
            &colors_toml("#101820", "#f0f0f0", "#3060c0", "#505050"),
        );

        let config = ThemeConfig::default();
        let first = resolve_palette_with_theme(&config, Some(dir.path()));
        assert_eq!(first.blade_bg, "#101820");
        assert_eq!(first.blade_fg, "#f0f0f0");
        assert_eq!(first.blade_hover, "#3060c0");
        assert_eq!(first.blade_border, "#505050");

        // Same config, only the active theme data changes.
        dir.write(
            "colors.toml",
            &colors_toml("#2a1030", "#e8e8ff", "#c06030", "#706070"),
        );
        let second = resolve_palette_with_theme(&config, Some(dir.path()));
        assert_eq!(second.blade_bg, "#2a1030");
        assert_eq!(second.blade_fg, "#e8e8ff");
        assert_eq!(second.blade_hover, "#c06030");
        assert_eq!(second.blade_border, "#706070");
        assert_ne!(first, second);
    }

    #[test]
    fn malformed_hex_falls_back_to_builtin() {
        assert_eq!(parse_hex_color("#abc"), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(parse_hex_color("#A1B2C3"), Some([0xa1, 0xb2, 0xc3]));
        for bad in [
            "#12", "#1234", "#12345", "#1234567", "#gggggg", "red", " #123456", "#123456 ",
        ] {
            assert_eq!(parse_hex_color(bad), None, "accepted malformed {bad:?}");
        }

        let dir = TempHome::new("malformed");
        dir.write(
            "colors.toml",
            "background = \"#nope\"\nforeground = \"#12345\"\naccent = \"nope\"\nmuted = \"#12345678\"\n",
        );
        let palette = resolve_palette_with_theme(&ThemeConfig::default(), Some(dir.path()));
        assert_eq!(palette, builtin_fallback());
    }

    #[test]
    fn invalid_override_keeps_previous_layer() {
        let dir = TempHome::new("invalid-override");
        dir.write(
            "colors.toml",
            &colors_toml("#101820", "#f0f0f0", "#3060c0", "#505050"),
        );
        let config = ThemeConfig {
            blade_bg: Some("#bogus".to_string()),
            ..ThemeConfig::default()
        };
        let palette = resolve_palette_with_theme(&config, Some(dir.path()));
        assert_eq!(palette.blade_bg, "#101820");
    }

    #[test]
    fn overrides_beat_theme() {
        let dir = TempHome::new("overrides");
        dir.write(
            "colors.toml",
            &colors_toml("#101010", "#f0f0f0", "#3060c0", "#505050"),
        );
        let config = ThemeConfig {
            omarchy_sync: true,
            scrim: Some("#010203".to_string()),
            blade_bg: Some("#ABCDEF".to_string()),
            blade_hover: Some("#123456".to_string()),
            blade_fg: Some("#fedcba".to_string()),
            blade_border: Some("#334455".to_string()),
        };
        let palette = resolve_palette_with_theme(&config, Some(dir.path()));
        assert_eq!(palette.scrim, "#010203");
        assert_eq!(palette.blade_bg, "#abcdef");
        assert_eq!(palette.blade_hover, "#123456");
        assert_eq!(palette.blade_fg, "#fedcba");
        assert_eq!(palette.blade_border, "#334455");
    }

    #[test]
    fn omarchy_sync_false_ignores_theme_dir() {
        let dir = TempHome::new("sync-off");
        dir.write(
            "colors.toml",
            &colors_toml("#101820", "#f0f0f0", "#3060c0", "#505050"),
        );
        let config = ThemeConfig {
            omarchy_sync: false,
            ..ThemeConfig::default()
        };
        let palette = resolve_palette_with_theme(&config, Some(dir.path()));
        assert_eq!(palette, builtin_fallback());
    }

    #[test]
    fn low_contrast_hover_flips_fg() {
        let light_text = ThemeConfig {
            blade_hover: Some("#aaaaaa".to_string()),
            blade_fg: Some("#ffffff".to_string()),
            ..ThemeConfig::default()
        };
        let palette = resolve_palette_with_theme(&light_text, None);
        assert_eq!(palette.blade_hover, "#aaaaaa");
        assert_eq!(palette.blade_fg, "#121212");

        let dark_text = ThemeConfig {
            blade_hover: Some("#333333".to_string()),
            blade_fg: Some("#121212".to_string()),
            ..ThemeConfig::default()
        };
        let palette = resolve_palette_with_theme(&dark_text, None);
        assert_eq!(palette.blade_fg, "#ffffff");
    }

    #[test]
    fn blade_override_replaces_hover_and_reruns_contrast_guard() {
        let base = Palette {
            blade_hover: "#2f6feb".to_string(),
            blade_fg: "#ffffff".to_string(),
            ..builtin_fallback()
        };

        let overridden = apply_blade_override(&base, Some("#aaaaaa"));
        assert_eq!(overridden.blade_hover, "#aaaaaa");
        assert_eq!(overridden.blade_fg, "#121212");

        assert_eq!(apply_blade_override(&base, None), base);
        assert_eq!(apply_blade_override(&base, Some("not-a-color")), base);
    }

    #[test]
    fn colors_toml_uses_key_priority_and_nested_tables() {
        let dir = TempHome::new("toml-priority");
        dir.write(
            "colors.toml",
            r##"
[palette]
bg = "#111111"
background = "#222222"
text = "#eeeeee"
hover = "#333333"
accent = "#444444"
dark_foreground = "#555555"
muted = "#666666"
border = "#777777"
"##,
        );
        let raw = load_omarchy_palette(dir.path()).expect("colors.toml palette");
        assert_eq!(raw.bg.as_deref(), Some("#222222"));
        assert_eq!(raw.fg.as_deref(), Some("#eeeeee"));
        assert_eq!(raw.accent.as_deref(), Some("#444444"));
        assert_eq!(raw.border.as_deref(), Some("#666666"));
    }

    #[test]
    fn gradient_values_are_skipped() {
        let dir = TempHome::new("gradients");
        dir.write(
            "colors.toml",
            r##"
background = "#abc"
foreground = "#f0f0f0"
accent = "#3060c0 #74c7ec 35deg"
muted = "linear-gradient(#111111, #222222)"
dark_foreground = "#0a0a0a"
"##,
        );
        let raw = load_omarchy_palette(dir.path()).expect("colors.toml palette");
        assert_eq!(raw.bg, None, "shorthand hex is not valid theme data");
        assert_eq!(raw.fg.as_deref(), Some("#f0f0f0"));
        assert_eq!(raw.accent, None, "gradient must not become a flat color");
        assert_eq!(raw.border.as_deref(), Some("#0a0a0a"));
    }

    #[test]
    fn css_fallback_uses_first_seen_hex_tokens_in_sorted_files() {
        let dir = TempHome::new("css-fallback");
        dir.write("a.css", ".x { color: #112233; border: #445566; }\n");
        dir.write("b.conf", "active = #778899\nignored = #12345678\n");
        dir.write("ignored.txt", "#000001\n");

        let raw = load_omarchy_palette(dir.path()).expect("css fallback palette");
        assert_eq!(raw.accent.as_deref(), Some("#112233"));
        assert_eq!(raw.bg.as_deref(), Some("#445566"));
        assert_eq!(raw.fg.as_deref(), Some("#778899"));
        assert_eq!(raw.border, None);
    }

    #[test]
    fn shell_toml_scrim_preferred_then_background_derived() {
        let dir = TempHome::new("shell-scrim");
        dir.write(
            "colors.toml",
            &colors_toml("#1e1e2e", "#cdd6f4", "#89b4fa", "#6c7086"),
        );
        dir.write(
            "shell.toml",
            "[menu]\nscrim = \"#0b0b0b\"\nscrim-alpha = 0.42\n",
        );

        let palette = resolve_palette_with_theme(&ThemeConfig::default(), Some(dir.path()));
        assert_eq!(palette.scrim, "#0b0b0b");
        assert_eq!(palette.scrim_alpha, 0.42);

        // Missing alpha keeps the documented default.
        dir.write("shell.toml", "[menu]\nscrim = \"#0b0b0b\"\n");
        let default_alpha = resolve_palette_with_theme(&ThemeConfig::default(), Some(dir.path()));
        assert_eq!(default_alpha.scrim_alpha, DEFAULT_SCRIM_ALPHA);

        // Unparseable generated scrim falls back to the background tint.
        dir.write("shell.toml", "[menu]\nscrim = \"#0b0b0b #111111 35deg\"\n");
        let derived = resolve_palette_with_theme(&ThemeConfig::default(), Some(dir.path()));
        assert_eq!(derived.scrim, derive_scrim("#1e1e2e"));
        assert_eq!(derived.scrim_alpha, DEFAULT_SCRIM_ALPHA);
    }

    #[test]
    fn state_home_theme_wins_over_legacy_config_theme() {
        let home = TempHome::new("state-wins-home");
        let state = TempHome::new("state-wins-state");
        let state_theme = state.path().join("omarchy/current/theme");
        let legacy_theme = home.path().join(".config/omarchy/current/theme");
        fs::create_dir_all(&state_theme).expect("create state theme dir");
        fs::create_dir_all(&legacy_theme).expect("create legacy theme dir");
        fs::write(
            state_theme.join("colors.toml"),
            colors_toml("#101010", "#f0f0f0", "#3060c0", "#505050"),
        )
        .expect("write state colors.toml");
        fs::write(
            legacy_theme.join("colors.toml"),
            colors_toml("#202020", "#e0e0e0", "#c04030", "#606060"),
        )
        .expect("write legacy colors.toml");

        let selected = active_theme_dir_with(
            home.path().to_str().expect("utf-8 temp path"),
            state.path().to_str().expect("utf-8 temp path"),
        )
        .expect("state theme selected");
        assert_eq!(selected, state_theme);
        let palette = resolve_palette_with_theme(&ThemeConfig::default(), Some(&selected));
        assert_eq!(palette.blade_bg, "#101010");
        assert_eq!(palette.blade_hover, "#3060c0");
    }

    #[test]
    fn legacy_theme_used_when_state_home_absent() {
        let home = TempHome::new("legacy-home");
        let legacy_theme = home.path().join(".config/omarchy/current/theme");
        fs::create_dir_all(&legacy_theme).expect("create legacy theme dir");
        fs::write(
            legacy_theme.join("colors.toml"),
            colors_toml("#303030", "#f0f0f0", "#3060c0", "#505050"),
        )
        .expect("write legacy colors.toml");

        // Empty XDG_STATE_HOME means $HOME/.local/state, which has no theme.
        let selected = active_theme_dir_with(home.path().to_str().expect("utf-8 temp path"), "")
            .expect("legacy theme selected");
        assert_eq!(selected, legacy_theme);
        let palette = resolve_palette_with_theme(&ThemeConfig::default(), Some(&selected));
        assert_eq!(palette.blade_bg, "#303030");
    }

    #[test]
    fn default_xdg_state_home_lives_under_home() {
        let home = TempHome::new("state-default");
        let state_theme = home.path().join(".local/state/omarchy/current/theme");
        fs::create_dir_all(&state_theme).expect("create default state theme dir");

        let selected = active_theme_dir_with(home.path().to_str().expect("utf-8 temp path"), "");
        assert_eq!(selected.as_deref(), Some(state_theme.as_path()));
    }

    #[test]
    fn ui_palette_maps_resolved_roles() {
        let resolved = builtin_fallback();
        let ui = ui_palette(&resolved);
        assert_eq!(ui.bg, resolved.blade_bg);
        assert_eq!(ui.fg, resolved.blade_fg);
        assert_eq!(ui.accent, resolved.blade_hover);
        assert_eq!(ui.muted, resolved.blade_border);
        assert_eq!(ui.border, resolved.blade_border);
    }

    #[test]
    fn real_theme_files_parse_when_present() {
        // Reads the machine's actual active theme (quattro state-home first,
        // legacy symlink second). Skips gracefully where Omarchy is absent so
        // CI stays green; fails loudly only on *parse* errors.
        let Some(dir) = active_theme_dir() else {
            return;
        };
        let raw = load_omarchy_palette(&dir)
            .unwrap_or_else(|| panic!("active theme at {} yielded no palette", dir.display()));
        for hex in [&raw.bg, &raw.fg, &raw.accent, &raw.border]
            .into_iter()
            .flatten()
        {
            assert!(
                parse_hex_color(hex).is_some(),
                "non-hex token in real theme: {hex:?}"
            );
        }
        let ui = ui_palette(&resolve_palette(&ThemeConfig::default()));
        for role in [&ui.bg, &ui.fg, &ui.accent, &ui.muted, &ui.border] {
            assert!(parse_hex_color(role).is_some(), "unresolved role: {role:?}");
        }
    }
}
