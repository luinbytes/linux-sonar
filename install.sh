#!/usr/bin/env bash
# Build and install linux-sonar, its user configs, and its systemd services.

set -euo pipefail

REPO_DIR="$(cd "$(dirname "$0")" && pwd)"

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m!!\033[0m %s\n' "$*" >&2; }

build_flags=()
case "$#:${1:-}" in
    0:) ;;
    1:--headless) build_flags+=(--no-default-features) ;;
    *) warn "Usage: $0 [--headless]"; exit 2 ;;
esac

if ! command -v cargo >/dev/null; then
    warn "Cargo is required. Install Rust 1.100 or newer first."
    exit 1
fi

cd "$REPO_DIR"
say "Building sonar-mixer"
build_messages="$(cargo build --release --locked -p sonar-mixer \
    --message-format=json-render-diagnostics "${build_flags[@]}")"
if command -v jq >/dev/null; then
    executable="$(jq -r '
        select(.reason == "compiler-artifact"
            and .target.name == "sonar-mixer"
            and .target.kind == ["bin"])
        | .executable // empty
    ' <<<"$build_messages" | tail -n 1)"
else
    # shortcut: handles Cargo's compact JSON and plain paths; use jq for JSON-escaped paths.
    executable="$(grep -F '"reason":"compiler-artifact"' <<<"$build_messages" \
        | grep -F '"kind":["bin"]' \
        | grep -F '"name":"sonar-mixer"' \
        | sed -n 's/.*"executable":"\([^"\\]*\)".*/\1/p' \
        | tail -n 1 || true)"
fi
unset build_messages
if [[ -z "$executable" || ! -x "$executable" ]]; then
    warn "Cargo did not report a usable sonar-mixer executable. Install jq if the build path needs JSON decoding."
    exit 1
fi

audio_config_changed=false
install_audio_config() {
    if ! cmp -s "$1" "$2"; then
        audio_config_changed=true
    fi
    install -m 644 "$1" "$2"
}

# ── 1. Main binary ──────────────────────────────────────────────────────
say "Installing sonar-mixer to ~/.local/bin/"
mkdir -p "$HOME/.local/bin"
install -m 755 "$executable" "$HOME/.local/bin/sonar-mixer"

# Keystroke cues played when the mic input switches (CC0, see CREDITS).
say "Installing mic switch sounds to ~/.local/share/sonar-mixer/sounds/"
mkdir -p "$HOME/.local/share/sonar-mixer/sounds"
install -m 644 "$REPO_DIR"/assets/sounds/* "$HOME/.local/share/sonar-mixer/sounds/"

# ── 2. PipeWire virtual sinks ───────────────────────────────────────────
say "Installing PipeWire virtual sink config"
mkdir -p "$HOME/.config/pipewire/pipewire.conf.d"
install_audio_config "$REPO_DIR/config/pipewire/10-sonar-sinks.conf" \
    "$HOME/.config/pipewire/pipewire.conf.d/10-sonar-sinks.conf"

# These creation-time targets must be set by Pulse before WirePlumber links them.
say "Installing PipeWire-Pulse stream routing config"
mkdir -p "$HOME/.config/pipewire/pipewire-pulse.conf.d"
install_audio_config "$REPO_DIR/config/pipewire/60-sonar-stream-routing.conf" \
    "$HOME/.config/pipewire/pipewire-pulse.conf.d/60-sonar-routing.conf"

# ── 3. WirePlumber default routing ──────────────────────────────────────
say "Installing WirePlumber routing config"
mkdir -p "$HOME/.config/wireplumber/wireplumber.conf.d"
install_audio_config "$REPO_DIR/config/wireplumber/50-sonar-routing.conf" \
    "$HOME/.config/wireplumber/wireplumber.conf.d/50-sonar-routing.conf"

if [[ "$audio_config_changed" == true ]]; then
    warn "Audio config changed. Restart PipeWire, PipeWire-Pulse and WirePlumber, or log out and back in, to apply it."
fi

# ── 4. systemd user units ───────────────────────────────────────────────
say "Installing systemd user services"
mkdir -p "$HOME/.config/systemd/user"
install -m 644 "$REPO_DIR/systemd/sonar-daemon.service" \
    "$HOME/.config/systemd/user/sonar-daemon.service"
install -m 644 "$REPO_DIR/systemd/sonar-mic-filterchain.service" \
    "$HOME/.config/systemd/user/sonar-mic-filterchain.service"

# ── 5. Waybar scripts (optional) ────────────────────────────────────────
if [[ -d "$HOME/.config/waybar" ]]; then
    say "Installing waybar scripts"
    mkdir -p "$HOME/.config/waybar/scripts"
    install -m 755 "$REPO_DIR/waybar/sonar.py"         "$HOME/.config/waybar/scripts/sonar.py"
    install -m 755 "$REPO_DIR/waybar/sonar-channel.py" "$HOME/.config/waybar/scripts/sonar-channel.py"
else
    warn "Waybar not detected — skipping waybar scripts. Copy them manually from waybar/ if you use a different bar."
fi

# ── 6. Generate initial mic filter-chain config ─────────────────────────
say "Generating initial mic filter-chain config"
"$HOME/.local/bin/sonar-mixer" --write-mic-config

# ── 7. Enable and start services ────────────────────────────────────────
say "Enabling systemd services"
systemctl --user daemon-reload
if systemctl --user is-active --quiet sonar-daemon.service; then
    say "Restarting sonar-daemon.service"
    systemctl --user restart sonar-daemon.service
fi
systemctl --user enable --now sonar-daemon.service
systemctl --user enable --now sonar-mic-filterchain.service

say "Done."
cat <<EOF

  Next steps:
EOF
if [[ ${#build_flags[@]} -eq 0 ]]; then
    printf "    • Run 'sonar-mixer' to open the GUI.\n"
fi
cat <<EOF
    • If you're NOT using a SteelSeries Arctis Nova 7, edit:
        ~/.config/pipewire/pipewire.conf.d/10-sonar-sinks.conf
      and replace the 'target.object' lines with your own ALSA output node
      (find it with: pactl list sinks short | grep alsa_output).
      Then: systemctl --user restart pipewire
    • Waybar module (if you want channel volumes in your bar):
        "custom/sonar": {
            "exec": "~/.config/waybar/scripts/sonar.py",
            "interval": 2,
            "return-type": "json",
            "on-click": "sonar-mixer"
        }

EOF
