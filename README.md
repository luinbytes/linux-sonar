# linux-sonar

SteelSeries Sonar for Linux. Per-app audio routing, ChatMix balance, and mic effects on PipeWire + WirePlumber. Written in Rust with a GPUI desktop mixer.

Built for the Arctis Nova 7 on Arch. Works with any PipeWire stereo output sink, just point the virtual channels at your `alsa_output.*` node.

By [@luinbytes](https://github.com/luinbytes) · [Portfolio](https://luinbytes.github.io)

## Features

Five virtual channels (Game, Chat, Media, AUX, VoiceChat) each appear as a regular audio sink. Route apps to any channel via the GUI or `routing.json`. Volumes persist across reboots through WirePlumber state files.

ChatMix slider maps to Game/Chat balance. Supports the Arctis Nova 7 hardware ChatMix wheel over USB-HID (~50 ms polling). The on-screen slider works with any headset.

Mic effects chain: RNNoise (LADSPA) > Gate > 8-band EQ > Compressor > Limiter. Runs as its own PipeWire filter-chain subprocess. Parameter changes debounce for 600 ms, then fade out, restart, fade back in. No clicks on the other end. Optional live auto-tune watches mic levels during silence and nudges gate threshold, compressor makeup, and RNNoise strength toward sane defaults.

Waybar integration included.

## Architecture

```
                          ┌──────────────────────────────────┐
                          │       ~/.config/pipewire/        │
                          │       10-sonar-sinks.conf        │
                          │                                  │
  app A  ──┐              │  5 × filter-chain virtual sinks  │
  app B  ──┤              │  (Game / Chat / Media / AUX /    │
  app C  ──┼──► Sonar_X ──┤   VoiceChat). Each is a passthru │──►  headset
  app D  ──┤              │  that pins to the headset via    │     (ALSA node)
  app E  ──┘              │  target.object                   │
                          └──────────────────────────────────┘

    ▲  pactl move-sink-input   ▲  wpctl set-volume / set-mute
    │                          │
    └──────────── sonar-mixer ─┘
                (Rust binary: GUI + daemon)
                       │
                       ├─► reads routing.json, enforces per-app routing
                       ├─► reads ChatMix HID wheel, applies to Game/Chat
                       ├─► writes mic-filter-chain.conf from mic-effects.json
                       └─► restarts sonar-mic-filterchain.service on change
```

Virtual sinks are five `libpipewire-module-filter-chain` blocks in `config/pipewire/10-sonar-sinks.conf`. Each passes through to the headset via `target.object`.

Per-app routing runs in `sonar-mixer --daemon`. Polls `wpctl status` + `pactl list sink-inputs` every ~1.5 s and moves streams whose preferred channel doesn't match their current sink. WirePlumber persists the move after the first route.

Mic path: raw mic feeds `sonar-mic-filterchain.service`, an isolated PipeWire subprocess running a filter-chain config generated from `mic-effects.json`. The chain is RNNoise > Calf Gate > Calf Equalizer8Band > Calf Compressor > Calf Limiter. Any subset of stages can be enabled.

## Dependencies

Arch packages (translate for your distro):
- Build: Rust 1.100 or newer (`rust`) and `base-devel` for native build tools.

At runtime:
- `pipewire`, `pipewire-pulse`, `wireplumber`
- `libpulse` (for `pactl` and `parec`)
- `calf` (gate, EQ, compressor, limiter)
- `rnnoise-ladspa` ([librnnoise_ladspa.so](https://github.com/werman/noise-suppression-for-voice))
- ChatMix wheel: `hidapi` and access to the headset's `/dev/hidraw*` device
- GUI: `wayland`, `vulkan-icd-loader` and a working Vulkan driver
- Optional Waybar widgets: `waybar` and `python`

## Install

```sh
git clone https://github.com/luinbytes/linux-sonar.git
cd linux-sonar
./install.sh
```

The installer runs `cargo build --release --locked -p sonar-mixer` and installs the binary in `~/.local/bin/`. It installs the PipeWire and WirePlumber configs, copies the Waybar scripts if `~/.config/waybar/` exists, generates the mic config, and enables the systemd user services. If the Sonar daemon is already running, it restarts it to pick up the new binary.

If the audio config changed, restart PipeWire, PipeWire-Pulse and WirePlumber, or log out and back in. The installer doesn't restart the audio stack.

Run `./install.sh --headless` for the daemon and CLI only. This builds with `--no-default-features`, leaving out the GUI.

Make sure `~/.local/bin` is in your `PATH`.

## Usage

Run `sonar-mixer` with no arguments to open the GUI. The **Mixer** tab has five channel strips with volume and mute controls, a ChatMix slider for Game/Chat balance, and a routing panel for sending apps to channels. Use the **Mic** tab to choose the input and adjust effects.

### Keyboard

- Ctrl+R: Refresh
- Ctrl+S: Save preset
- Escape: Close popovers

### CLI

| Flag | What it does |
| ---- | ------------ |
| `--daemon` | Run per-app routing, hardware ChatMix, and mic auto-tune |
| `--route <node-id> <Channel>` | Route a stream to Game, Chat, Media, AUX, or VoiceChat |
| `--set-mic-input <hyperx\|hyperx_mono\|arctis>` | Switch the raw mic input |
| `--write-mic-config` | Regenerate the PipeWire mic filter-chain config |

Exit codes: `0` for success, `1` for a runtime failure, `2` for a usage error.
`--write-mic-config` is an exception: it logs write failures but still exits
with `0` for compatibility with systemd's `ExecStartPre`.

**Config files** (`~/.config/sonar-mixer/`):

| File                     | Written by | Purpose |
| ------------------------ | ---------- | ------- |
| `routing.json`           | GUI        | Per-app channel map |
| `mic-effects.json`       | GUI        | Mic effect parameters + live-tune state |
| `mic-filter-chain.conf`  | `--write-mic-config` | Generated PipeWire filter-chain config |
| `chatmix-base.json`      | GUI        | Game/Chat volume snapshot for ChatMix baseline |

See `examples/routing.example.json` for the routing format.

**Waybar**:

```jsonc
"custom/sonar": {
    "exec": "~/.config/waybar/scripts/sonar.py",
    "interval": 2,
    "return-type": "json",
    "on-click": "sonar-mixer"
}
```

`sonar.py` shows all five channels. `sonar-channel.py <ChannelName>` shows one. Useful for splitting Game+Chat and Media+AUX across your bar.

## Adapting to other hardware

Three places reference the Arctis Nova 7. To use a different headset or DAC:

**1. ALSA output node.** Find yours with `pactl list sinks short | grep alsa_output`. Open `~/.config/pipewire/pipewire.conf.d/10-sonar-sinks.conf` and replace all five occurrences of `alsa_output.usb-SteelSeries_Arctis_Nova_7-00.analog-stereo` with your node. Restart with `systemctl --user restart pipewire`.

**2. Suspend-timeout rule.** Open `~/.config/wireplumber/wireplumber.conf.d/50-sonar-routing.conf` and replace the `node.name` match. Delete the rule entirely if suspend-pops aren't a problem.

**3. ChatMix wheel.** If your headset has no ChatMix HID, use the on-screen slider. To add support for a different HID protocol, see `crates/sonar-core/src/chatmix.rs`. Patches welcome.

**Mic input.** The source mappings live in `crates/sonar-core/src/mic/input.rs`. Add your ALSA source name there.

## Troubleshooting

**Sinks don't appear.** Check `systemctl --user status pipewire` and `pactl list sinks short | grep Sonar`. Syntax errors in the config kill the sink silently. Check `journalctl --user -u pipewire`. A typo in `target.object` prevents the sink from loading.

**Per-app routing doesn't stick.** Ensure `systemctl --user status sonar-daemon` is active. WirePlumber must be allowed to persist stream properties. Check that `~/.local/state/wireplumber/stream-properties` exists and updates on route changes.

**Mic effects click on parameter change.** The subprocess is crashing on restart. Check `journalctl --user -u sonar-mic-filterchain` for a SIGSEGV. Usually a Calf plugin compatibility issue with your PipeWire version.

**EasyEffects breaks routing.** Its output pipeline intercepts every stream globally and bypasses per-channel routing. Disable the EasyEffects output pipeline. Its input pipeline is fine, though redundant with the RNNoise chain here.

## Development

```sh
cargo test -p sonar-core
cargo run -p sonar-mixer
```

## License

GPL-3.0.

<p align="center">
  <a href="https://luinbytes.dev"><img src=".github/luinbytes-88x31.gif" width="88" height="31" alt="luinbytes.dev"></a>
</p>
