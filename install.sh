#!/usr/bin/env bash
# install.sh — install omafanu from source.
#
#   ./install.sh [--prefix DIR] [--no-hyprland]
#
# Installs the binary, scaffolds ~/.config/omafanu/plugin.yaml (0600, only
# when missing), and — on Hyprland — wires the SUPER+R bind plus the blur
# layerrule idempotently, then reloads the compositor.
#
# System dependencies are *checked, not installed*: if anything is missing
# the script prints the exact install command and exits non-zero.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="$HOME/.local"
WITH_HYPR=true

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) PREFIX="${2:?--prefix needs a directory}"; shift 2 ;;
    --no-hyprland) WITH_HYPR=false; shift ;;
    -h | --help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *) echo "install.sh: unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
done

BIN_DIR="$PREFIX/bin"
CONFIG_DIR="$HOME/.config/omafanu"
CONFIG_FILE="$CONFIG_DIR/plugin.yaml"
BINDINGS="$HOME/.config/hypr/bindings.lua"
LOOKNFEEL="$HOME/.config/hypr/looknfeel.lua"

missing=()
need() {
  # need <binary> <pacman-package>
  if ! command -v "$1" >/dev/null 2>&1; then
    missing+=("$2")
  fi
}

check_deps() {
  echo "==> Checking dependencies"
  need cargo rust
  need pkg-config pkgconf
  for pc in gtk4 gtk4-layer-shell-0; do
    if ! pkg-config --exists "$pc" 2>/dev/null; then
      case "$pc" in
        gtk4) missing+=("gtk4") ;;
        gtk4-layer-shell-0) missing+=("gtk4-layer-shell") ;;
      esac
    fi
  done
  # De-duplicate while preserving order.
  local uniq=()
  for dep in ${missing[@]+"${missing[@]}"}; do
    [[ " ${uniq[*]} " == *" $dep "* ]] || uniq+=("$dep")
  done
  missing=(${uniq[@]+"${uniq[@]}"})
  if [[ ${#missing[@]} -gt 0 ]]; then
    echo "install.sh: missing system dependencies: ${missing[*]}" >&2
    if command -v pacman >/dev/null 2>&1; then
      echo "install.sh: install them with:" >&2
      echo "  sudo pacman -S --needed base-devel ${missing[*]}" >&2
    fi
    exit 1
  fi
}

install_binary() {
  echo "==> Installing omafanu to $BIN_DIR"
  mkdir -p "$BIN_DIR"
  cargo install --path "$REPO_DIR" --root "$PREFIX"
}

ensure_config() {
  if [[ -f "$CONFIG_FILE" ]]; then
    echo "==> Config exists: $CONFIG_FILE"
    return 0
  fi
  echo "==> Scaffolding example config: $CONFIG_FILE"
  mkdir -p "$CONFIG_DIR"
  cat > "$CONFIG_FILE" <<'EOF'
geometry:
  base_size: M
  step_percent: 20
blades:
  - name: "Daily"
    blocks:
      - label: "Terminal"
        exec: "alacritty"
      - label: "Browser"
        exec: "firefox"
EOF
  chmod 600 "$CONFIG_FILE"
  echo "    (edit it with your own blades and blocks)"
}

ensure_bind() {
  if grep -q "omafanu fan" "$BINDINGS" 2>/dev/null; then
    echo "==> Hyprland bind already present"
    return 0
  fi
  echo "==> Adding SUPER+R bind to $BINDINGS"
  cat >> "$BINDINGS" <<'EOF'

-- omafanu radial fan (https://github.com/bjornramberg/omafanu).
o.bind("SUPER + R", "omafanu fan", "omafanu")
EOF
}

ensure_layerrule() {
  if grep -q 'namespace = "\^omafanu\$"' "$LOOKNFEEL" 2>/dev/null; then
    echo "==> Hyprland layerrule already present"
    return 0
  fi
  echo "==> Adding omafanu layerrule to $LOOKNFEEL"
  cat >> "$LOOKNFEEL" <<'EOF'

-- omafanu overlay surface: blur the desktop behind the fan (namespace `omafanu`).
hl.layer_rule({
  match = { namespace = "^omafanu$" },
  blur = true,
  ignore_alpha = 0.2,
})
EOF
}

reload_hyprland() {
  if command -v hyprctl >/dev/null 2>&1; then
    echo "==> Reloading Hyprland"
    hyprctl reload >/dev/null
  fi
}

verify() {
  [[ -x "$BIN_DIR/omafanu" ]] || {
    echo "install.sh: verification failed: $BIN_DIR/omafanu missing" >&2
    exit 1
  }
  if [[ "$WITH_HYPR" == true ]] && command -v hyprctl >/dev/null 2>&1; then
    if hyprctl binds 2>/dev/null | grep -q "omafanu fan"; then
      echo "==> Verified: SUPER+R bind is live"
    else
      echo "install.sh: warning: bind not found in 'hyprctl binds'" >&2
    fi
  fi
}

check_deps
install_binary
ensure_config
if [[ "$WITH_HYPR" == true ]]; then
  ensure_bind
  ensure_layerrule
  reload_hyprland
fi
verify

cat <<EOF
==> Done. Press SUPER+R: the fan opens on your cursor.
    Config : $CONFIG_FILE
    Binary : $BIN_DIR/omafanu
    Left-click runs a block, Esc/right-click dismisses.
EOF
