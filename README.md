# omafanu

A single-shot, cursor-anchored **radial launcher for Hyprland** (built for Omarchy).

Press a hotkey and a fan of blades springs open exactly where your cursor is,
the desktop blurring behind it. Each blade is a group; each block along a
blade runs one app or script. Left-click once — the fan closes, your command
launches detached, and the blur fades away. Nothing stays resident, nothing
indexes your system, nothing to configure beyond one YAML file.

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
  base_size: M         # S | M | L | XL (innermost block size)
  step_percent: 20     # 10 | 20 | 30 (each outward block grows by this %)
  start_angle_deg: -90 # -90 = first blade points straight up

blades:
  - name: "Daily"
    color: null        # optional per-blade hover override
    blocks:
      - label: "Terminal"
        exec: "alacritty"
      - label: "Disk Check"
        exec: ["sh", "-c", "df -h; read -n 1"]
        terminal: true # run inside your default terminal
```

Execution is direct `argv` — never a shell string. A leading `~` expands to
`$HOME`; shell features need an explicit `["sh", "-c", "..."]`.
`terminal: true` resolves `$TERMINAL` first, then the fallback probe
(`ghostty`, `kitty`, `alacritty`, `foot`, `wezterm`).

Geometry notes: the fan always spreads blades evenly over 360°, the blade
count is capped by hub geometry (`N_max`, printed if you exceed it), and the
fan shifts inward with a tether line when your cursor is near a screen edge.

## How it works

- **Overlay**: fullscreen `OVERLAY` layer-shell surface on the cursor's
  monitor, `EXCLUSIVE` keyboard while open. Blades are drawn as Cairo annular
  sectors; hover and clicks use analytical polar hit-testing, never bounding
  boxes.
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
