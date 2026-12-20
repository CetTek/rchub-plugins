# Display & Audio plugin

Windows-focused RCHub protocol v2 plugin for multi-monitor display modes, screen power, monitor brightness, and audio output/input device switching and volume control.

## Scope & overlap with existing plugins

- `plugins/power` handles OS power states (`shutdown`, `restart`, `lock`, `sleep`, `hibernate`). It does not expose screen off/wake.
- `plugins/media` handles SMTC playback controls and default output volume/mute. It does not expose audio device enumeration/switching, microphone (input) volume/mute, or display controls.
- `plugins/display-audio` keeps its methods under `display.*`, `screen.*`, `brightness.*`, and `audio.*`.

## Methods

| Method | Params | Description |
| --- | --- | --- |
| `display.mode.set` | `{ "mode": "internal" \| "clone" \| "extend" \| "external" }` | Switch `Win + P` display topology via `SetDisplayConfig` (`DisplaySwitch.exe` fallback). |
| `display.mode.status` | `{}` | List active monitors, primary flag, and bounds. |
| `screen.power` | `{ "action": "off" \| "wake" }` | Turn displays off (`SC_MONITORPOWER` `2`) or wake (`-1` + tiny relative `SendInput` move). |
| `brightness.get` | `{}` | Query internal (WMI) and external (DDC/CI via `Dxva2`) controllable monitors. |
| `brightness.set` | `{ "level": 0..100, "monitorId"?: string }` | Set brightness on all controllable monitors or a specific `monitorId`. |
| `audio.devices.list` | `{}` | List active output (render) and input (capture) devices with default flags, volume, and mute. |
| `audio.device.set_default` | `{ "deviceId": string, "flow"?: "output" \| "input" }` | Switch default endpoint via Core Audio `IPolicyConfig` across all roles. |
| `audio.volume.get` | `{ "flow"?: "output" \| "input", "deviceId"?: string }` | Read endpoint volume (0–100) and mute state. |
| `audio.volume.set` | `{ "level": 0..100, "flow"?: "output" \| "input", "deviceId"?: string }` | Set endpoint volume (0–100). |
| `audio.mute.set` | `{ "muted"?: bool, "flow"?: "output" \| "input", "deviceId"?: string }` | Set or toggle endpoint mute. |

## Build & test

```powershell
cargo test --manifest-path plugins/display-audio/Cargo.toml
cargo build --release --manifest-path plugins/display-audio/Cargo.toml
```

Package locally with:

```powershell
python plugins/display-audio/package.py
```

## Notes

- Requires Windows for hardware actions. Non-Windows builds compile with a stub that returns `platform_error`.
- `IPolicyConfig` is an undocumented Windows COM interface (`{f8679f50-850a-41cf-9c72-430f290290c8}`) used widely by Windows audio switchers; errors are surfaced cleanly if unavailable.
- Internal panel brightness uses WMI (`root/wmi` `WmiMonitorBrightness` / `WmiMonitorBrightnessMethods`) via `powershell.exe` with `CREATE_NO_WINDOW`. External monitor brightness uses native `Dxva2` DDC/CI APIs.
