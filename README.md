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

## Build

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```
