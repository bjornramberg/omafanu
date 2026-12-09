//! Gate 1 — `plugin.yaml` schema, parsing and validation (§4).
//!
//! File-level safety gates (permission bits, size caps) live in the
//! hardening module (Gate 3); this module owns pure parse + validate so its
//! errors always carry a config field path.

use serde::Deserialize;
use std::fmt;

/// Top-level `plugin.yaml` document.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // staging: theme/geometry wired in Gates 2/4
pub struct PluginConfig {
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub geometry: GeometryConfig,
    #[serde(default)]
    pub menu: MenuConfig,
    pub blades: Vec<Blade>,
}

/// `menu:` table: behavior switches. Everything defaults off/cursor so old
/// configs behave exactly as before.
#[derive(Debug, Clone, Deserialize)]
pub struct MenuConfig {
    /// Where the fan opens: `cursor` (default) or `monitor` center.
    #[serde(default = "default_placement")]
    pub placement: Placement,
    /// Skip the open animation and hover interpolation.
    #[serde(default)]
    pub reduced_motion: bool,
    /// Releasing Super launches the current selection. Off by default.
    #[serde(default)]
    pub hold_release: bool,
}

impl Default for MenuConfig {
    fn default() -> Self {
        Self {
            placement: Placement::Cursor,
            reduced_motion: false,
            hold_release: false,
        }
    }
}

/// Menu origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placement {
    Cursor,
    Monitor,
}

fn default_placement() -> Placement {
    Placement::Cursor
}

/// `theme:` table. `None` = fall through to the next palette layer (§6).
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // staging: consumed by theme adapter (Gate 4)
pub struct ThemeConfig {
    #[serde(default = "default_true")]
    pub omarchy_sync: bool,
    #[serde(default)]
    pub scrim: Option<String>,
    #[serde(default)]
    pub blade_bg: Option<String>,
    #[serde(default)]
    pub blade_hover: Option<String>,
    #[serde(default)]
    pub blade_fg: Option<String>,
    #[serde(default)]
    pub blade_border: Option<String>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            omarchy_sync: true,
            scrim: None,
            blade_bg: None,
            blade_hover: None,
            blade_fg: None,
            blade_border: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// `geometry:` table.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // staging: consumed by geometry engine (Gate 2)
pub struct GeometryConfig {
    #[serde(default = "default_base_size")]
    pub base_size: BaseSize,
    #[serde(default = "default_step_percent")]
    pub step_percent: u32,
    #[serde(default = "default_start_angle")]
    pub start_angle_deg: f64,
    #[serde(default = "default_deadzone")]
    pub inner_deadzone_px: f64,
    #[serde(default = "default_gap")]
    pub radial_gap_px: f64,
    #[serde(default = "default_gap")]
    pub angular_gap_px: f64,
}

impl Default for GeometryConfig {
    fn default() -> Self {
        Self {
            base_size: BaseSize::M,
            step_percent: 20,
            start_angle_deg: -90.0,
            inner_deadzone_px: 28.0,
            radial_gap_px: 6.0,
            angular_gap_px: 6.0,
        }
    }
}

fn default_base_size() -> BaseSize {
    BaseSize::M
}
fn default_step_percent() -> u32 {
    20
}
fn default_start_angle() -> f64 {
    -90.0
}
fn default_deadzone() -> f64 {
    28.0
}
fn default_gap() -> f64 {
    6.0
}

/// Innermost-block size preset (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum BaseSize {
    S,
    M,
    L,
    XL,
}

/// One fan blade: an ordered list of outward blocks (§1).
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // staging: color override wired in Gate 4
pub struct Blade {
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    /// Optional short tag drawn along the blade near the hub
    /// (uppercased, muted, e.g. `tag: "daily"`).
    #[serde(default)]
    pub tag: Option<String>,
    pub blocks: Vec<Block>,
}

/// One clickable block: runs exactly one command or script.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // staging: terminal flag wired in Gate 5
pub struct Block {
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    /// Optional one-liner shown in the hub under the block's name.
    #[serde(default)]
    pub description: Option<String>,
    pub exec: Exec,
    #[serde(default)]
    pub terminal: bool,
}

/// `exec` accepts a YAML list (preferred) or a single string (§4).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Exec {
    Argv(Vec<String>),
    Cmd(String),
}

impl Exec {
    /// Direct argv: list as-is, string split on whitespace. No shell.
    pub fn argv(&self) -> Vec<String> {
        match self {
            Exec::Argv(v) => v.clone(),
            Exec::Cmd(s) => s.split_whitespace().map(str::to_string).collect(),
        }
    }
}

/// Validation failure with the offending config field path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub path: String,
    pub msg: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.msg)
    }
}

impl std::error::Error for ConfigError {}

fn err(path: impl Into<String>, msg: impl Into<String>) -> ConfigError {
    ConfigError {
        path: path.into(),
        msg: msg.into(),
    }
}

impl PluginConfig {
    /// Validate all §4 rules that do not need geometry (`N_max` is checked
    /// by the geometry engine in Gate 2).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.blades.is_empty() {
            return Err(err("blades", "must define at least 1 blade"));
        }
        match self.geometry.step_percent {
            10 | 20 | 30 => {}
            p => {
                return Err(err(
                    "geometry.step_percent",
                    format!("must be one of 10 | 20 | 30, got {p}"),
                ));
            }
        }
        if self.geometry.inner_deadzone_px <= 0.0 {
            return Err(err("geometry.inner_deadzone_px", "must be greater than 0"));
        }
        if self.geometry.radial_gap_px < 0.0 {
            return Err(err("geometry.radial_gap_px", "must not be negative"));
        }
        if self.geometry.angular_gap_px < 0.0 {
            return Err(err("geometry.angular_gap_px", "must not be negative"));
        }
        for (i, blade) in self.blades.iter().enumerate() {
            let bpath = format!("blades[{i}]");
            if blade.name.trim().is_empty() {
                return Err(err(format!("{bpath}.name"), "must not be empty"));
            }
            if blade.blocks.is_empty() {
                return Err(err(
                    format!("{bpath}.blocks"),
                    "must contain at least 1 block",
                ));
            }
            for (j, block) in blade.blocks.iter().enumerate() {
                let kpath = format!("{bpath}.blocks[{j}]");
                if block.label.trim().is_empty() {
                    return Err(err(format!("{kpath}.label"), "must not be empty"));
                }
                if block.exec.argv().is_empty() {
                    return Err(err(
                        format!("{kpath}.exec"),
                        "must provide a command (list or string)",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Parse YAML source and validate. Parse errors are returned with a
/// `yaml:`-prefixed path so callers always get a field path.
pub fn load_from_str(src: &str) -> Result<PluginConfig, ConfigError> {
    let cfg: PluginConfig =
        serde_yaml::from_str(src).map_err(|e| err("yaml", format!("parse error: {e}")))?;
    cfg.validate()?;
    Ok(cfg)
}

/// Default config location: `~/.config/omafanu/plugin.yaml`.
pub fn default_config_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
    std::path::Path::new(&home)
        .join(".config")
        .join("omafanu")
        .join("plugin.yaml")
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
theme:
  omarchy_sync: true
geometry:
  base_size: M
  step_percent: 20
  start_angle_deg: -90
  inner_deadzone_px: 28
  radial_gap_px: 6
  angular_gap_px: 6
blades:
  - name: "Fan blade A"
    blocks:
      - label: "Script A"
        exec: ["~/.local/bin/script-a"]
        terminal: true
      - label: "Browser"
        exec: "firefox"
      - label: "Disk Check"
        exec: ["sh", "-c", "df -h; read -n 1"]
        terminal: true
"#;

    #[test]
    fn valid_example_passes() {
        let cfg = load_from_str(VALID).expect("valid config");
        assert_eq!(cfg.blades.len(), 1);
        assert_eq!(cfg.blades[0].blocks.len(), 3);
        assert!(cfg.blades[0].blocks[0].terminal);
        assert!(!cfg.blades[0].blocks[1].terminal);
        // String exec splits into argv.
        assert_eq!(cfg.blades[0].blocks[1].exec.argv(), vec!["firefox"]);
    }

    #[test]
    fn empty_blocks_rejected_with_path() {
        let bad = r#"
geometry: {base_size: M, step_percent: 20}
blades:
  - name: "Empty"
    blocks: []
"#;
        let e = load_from_str(bad).unwrap_err();
        assert_eq!(e.path, "blades[0].blocks");
    }

    #[test]
    fn invalid_step_percent_rejected_with_path() {
        let bad = r#"
geometry: {base_size: M, step_percent: 25}
blades:
  - name: "A"
    blocks:
      - {label: "x", exec: "true"}
"#;
        let e = load_from_str(bad).unwrap_err();
        assert_eq!(e.path, "geometry.step_percent");
    }

    #[test]
    fn invalid_base_size_rejected() {
        let bad = r#"
geometry: {base_size: XXL, step_percent: 20}
blades:
  - name: "A"
    blocks:
      - {label: "x", exec: "true"}
"#;
        let e = load_from_str(bad).unwrap_err();
        assert!(e.path.starts_with("yaml"), "got {}", e.path);
    }

    #[test]
    fn missing_exec_rejected() {
        let bad = r#"
geometry: {base_size: S, step_percent: 10}
blades:
  - name: "A"
    blocks:
      - {label: "nope"}
"#;
        let e = load_from_str(bad).unwrap_err();
        assert!(e.path.starts_with("yaml"), "got {}", e.path);
    }

    #[test]
    fn empty_blades_rejected() {
        let bad = "blades: []\n";
        let e = load_from_str(bad).unwrap_err();
        assert_eq!(e.path, "blades");
    }

    #[test]
    fn menu_and_description_default_backward_compatible() {
        // Old configs without `menu:` or `description:` keep working.
        let cfg = load_from_str(VALID).expect("valid config");
        assert_eq!(cfg.menu.placement, Placement::Cursor);
        assert!(!cfg.menu.reduced_motion);
        assert!(!cfg.menu.hold_release);
        assert_eq!(cfg.blades[0].blocks[0].description, None);
    }

    #[test]
    fn menu_options_and_description_parse() {
        let src = r#"
menu:
  placement: monitor
  reduced_motion: true
  hold_release: true
blades:
  - name: "A"
    blocks:
      - {label: "x", exec: "true", description: "does x"}
"#;
        let cfg = load_from_str(src).expect("menu config");
        assert_eq!(cfg.menu.placement, Placement::Monitor);
        assert!(cfg.menu.reduced_motion);
        assert!(cfg.menu.hold_release);
        assert_eq!(
            cfg.blades[0].blocks[0].description.as_deref(),
            Some("does x")
        );
    }

    #[test]
    fn invalid_placement_rejected() {
        let bad = "menu: {placement: everywhere}\nblades: []\n";
        let e = load_from_str(bad).unwrap_err();
        assert!(e.path.starts_with("yaml"), "got {}", e.path);
    }

    #[test]
    fn tag_and_icon_are_optional_but_parsed() {
        let src = r#"
blades:
  - name: "A"
    tag: "daily"
    blocks:
      - {label: "x", icon: "★", exec: "true"}
"#;
        let cfg = load_from_str(src).expect("tag/icon config");
        assert_eq!(cfg.blades[0].tag.as_deref(), Some("daily"));
        assert_eq!(cfg.blades[0].blocks[0].icon.as_deref(), Some("★"));
        // Absent stays None (existing configs keep working).
        let plain = load_from_str(VALID).expect("valid config");
        assert_eq!(plain.blades[0].tag, None);
        assert_eq!(plain.blades[0].blocks[0].icon, None);
    }
}
