# omafanu

Single-shot, cursor-anchored radial launcher for Hyprland on Omarchy.

Gate 0 bootstrap. See `design_docs/` (local-only, gitignored) for the full
design document. Build gates follow §9 of that document:

0. Bootstrap (this commit) — Cargo bin, CI, ignores
1. Config & schema
2. Geometry engine
3. Hardening module
4. Omarchy theme adapter
5. Terminal resolver
6. Layer-shell UI
7. Launch, detach & fade

## Run

```sh
# Validate the config without opening anything is not a thing:
# omafanu always opens the fan. Config errors exit 2 with a field path.
omafanu
echo $? # 0 = ran or dismissed, 1 = compositor/launch failure,
        # 2 = bad config, 3 = session locked
```

Hyprland integration lives in `hypr/omafanu.conf`: Lua layer rules for
Omarchy/Hyprland 0.57+ (primary) and classic `.conf` rules for generic
0.53+ installs, plus the suggested `SUPER+SPACE` bind.

## Build

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```
