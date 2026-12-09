# omafanu

A single-shot, cursor-anchored **radial pie menu for Hyprland** (built for Omarchy).

Press a hotkey and a fan of equal annular sectors springs open exactly where
your cursor is, the desktop blurring behind it. Each sector runs one app or
script. Hover or arrow-key to a sector — its full name and description show
in the center hub — left-click or Enter to launch, and the menu is already
gone: the surface is destroyed before your command spawns, so the blur fades
away. Nothing stays resident, nothing indexes your system, nothing to
configure beyond one YAML file.

## Install

```sh
git clone https://github.com/bjornramberg/omafanu
cd omafanu
./install.sh
```

The installer checks dependencies (`rust`, `pkg-config`, GTK4, layer-shell —
it prints the exact `pacman` line if anything is missing), installs the
binary to `~/.local/bin`, scaffolds `~/.config/omafanu/plugin.yaml` (mode
`0600`, never overwritten), and wires the `SUPER+R` hotkey plus the blur
layer rule into your Hyprland config idempotently.

Options: `./install.sh --prefix DIR` to choose the install root,
`./install.sh --no-hyprland` to skip the compositor wiring.

Then press **SUPER+R**. Left-click runs a block, `Esc`/right-click dismisses.

## Configure

Everything lives in `~/.config/omafanu/plugin.yaml`:

```yaml
theme:
  omarchy_sync: true   # follow the active Omarchy theme; non-null hex wins

geometry:
  base_size: M         # S | M | L | XL (sector radii scale)
  step_percent: 20     # 10 | 20 | 30 (validated; reserved for two-ring mode)
  start_angle_deg: -90 # -90 = first sector points straight up (12 o'clock)
  inner_deadzone_px: 28
  angular_gap_px: 6    # constant-width gap between sectors

menu:
  placement: cursor   # or: monitor (fan opens centered on the monitor)
  reduced_motion: false
  hold_release: false # releasing Super launches the current selection

blades:
  - name: "Daily"
    color: null        # optional per-blade accent override
    tag: "daily"       # optional tag shown just outside the hub
    blocks:
      - label: "Terminal"
        icon: ""       # optional Nerd Font glyph, centered above the label
        exec: "alacritty"
        description: "GPU-accelerated terminal"  # optional hub subtitle
      - label: "Disk Check"
        exec: ["sh", "-c", "df -h; read -n 1"]
        terminal: true # run inside your default terminal
```

Execution is direct `argv` — never a shell string. A leading `~` expands to
`$HOME`; shell features need an explicit `["sh", "-c", "..."]`.
`terminal: true` resolves `$TERMINAL` first, then the fallback probe
(`ghostty`, `kitty`, `alacritty`, `foot`, `wezterm`).

Geometry notes: sectors always spread evenly over 360° (index 0 at 12 o'clock,
clockwise), the item count is capped by hub geometry (`N_max`, printed if you
exceed it, hard cap 12), and the fan shifts inward when your cursor is near a
screen edge. All text stays upright; hover or keyboard focus fills the sector
with the accent color, and number badges 1–9 launch directly.

## How it works

- **Overlay**: fullscreen `OVERLAY` layer-shell surface on the focused (or
  cursor's) monitor, `EXCLUSIVE` keyboard while open. Items are drawn as
  Cairo annular sectors with constant-width gaps, upright pangocairo text,
  and a center hub; hover and clicks use analytical polar hit-testing that
  matches the drawn wedges exactly.
- **Theme**: reads the active Omarchy palette as data (state-home theme dir,
  legacy symlink, or `colors.toml`), applies your overrides with a WCAG
  contrast guard. Switching themes needs no config edit.
- **Launch**: the surface is destroyed *before* spawning, so the compositor
  fades the blur back immediately. Commands spawn detached (`setsid`, stdio
  closed) and outlive the launcher — zero zombies.
- **Hardening**: permission gate on the config (owner-only, no
  group/world-writable), 256 KiB size cap, symlink-safe reads, lock-screen
  guard, defensive `hyprctl` parsing, no shell invocation, spawn logs carry
  labels only — never argv.

## Requirements

- Hyprland (0.53+ config syntax, or Lua-provider setups like Omarchy 4.x —
  both rule styles ship in `hypr/omafanu.conf`)
- GTK 4.18+ and `gtk4-layer-shell` system libraries
- Rust 1.93+ (edition 2021)

## Development

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

CI runs all four on every push to `main`. See `design_docs/` (local-only,
gitignored) for the full design document and per-module build gates.

## License

MIT — see [LICENSE](LICENSE).
