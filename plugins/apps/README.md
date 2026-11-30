# App Manager

**App Manager / Uygulama Yöneticisi** (`rchub.apps`) is a protocol 2 plugin for Windows x86-64. Desktop and Android use the same self-contained Turkish and English interface. Use Open for window controls, Background for grouped processes, and Launch for installed apps, an executable name, or a full local file path.

## Build and package

```powershell
cargo fmt --manifest-path plugins/apps/Cargo.toml -- --check
cargo test --manifest-path plugins/apps/Cargo.toml
cargo build --release --manifest-path plugins/apps/Cargo.toml
python plugins/apps/package.py
```

The packaging command creates `plugins/apps/apps-plugin-windows-x86_64.zip`. Install it through the desktop app's local package picker. See the [plugin development guide](../../docs/plugin-development.md) for the protocol and installation flow.

## Protocol methods

| Method | Parameters | Result |
| --- | --- | --- |
| `apps.windows` | `{}` | `{windows, truncated}`. Each row has `id` (decimal HWND string), `pid` (window owner), `process`, `title`, `state`, `foreground`, `processPid` (app process), `started` (creation time string or `null`), `closeProtected` and `forceProtected`. |
| `window.action` | `{id, pid, action}` | `{accepted: true}` for `focus`, `back`, `minimize`, `maximize` and `restore`. `close` returns `{requested, remaining, force: false}` for the app process. Use the window owner PID here. |
| `processes.list` | `{query?, showSystem?, offset?}` | `{groups, total, nextOffset}`. Each group contains `name`, `count`, `memoryBytes`, `system`, `protected`, `hasWindow` and up to 12 `instances` of `{pid, started}`. |
| `process.close` | `{name, force}` or `{pid, started, force}` | `{requested, remaining, force}`. Use the exact executable name for a group or pass the PID and creation time returned by the plugin for one instance. |
| `apps.search` | `{query}` | `{apps, truncated}`. Each entry has `appId`, `name` and `kind` (`shortcut` or `packaged`). |
| `apps.icons` | `{keys}` | `{images, pending}`. `images` maps keys to 32 px PNG data URLs. Request `pending` keys again after a short delay. An omitted key has no available icon. |
| `apps.launch` | `{appId}` or `{target}` | `{accepted: true}`. Use an ID from search, a bare `.exe` name or an absolute local `.exe` or `.lnk` path. |

Window, process group and search rows carry a nullable `iconKey`. The key is opaque and valid for the current plugin session while the plugin has it in cache. The UI shows the letter immediately and replaces it in place when the image loads. It caches images and misses for the UI session. Windows can supply the window's own icon, an executable or shortcut icon, or a packaged app icon from AppsFolder. A verified guest of Application Frame Host uses the guest's icon when available.

For Start Menu shortcuts, Launch uses the configured local icon resource or falls back to the icon embedded in the local target. Both are shown without the shortcut arrow. The letter remains when neither resource can be read.

Open lists visible, titled taskbar-style windows by process name and numeric window ID. It resolves packaged app windows to their hosted process when Windows exposes it. The UI refreshes about every five seconds and updates state badges on the existing rows. Minimized windows always report `foreground: false`. Each window action rechecks HWND ownership. Focus tries foreground activation and asynchronous window activation. If needed, it cycles the target through minimize and restore, preserving maximized state. It checks the actual foreground window after each attempt. Send to back lowers the target and uses the same focus routine to hand off foreground to the next eligible non-minimized app window. If the handoff fails or no eligible window is open, it releases foreground and returns the target to the bottom without activating it. The fallback minimizes and restores a normal window. For a maximized window it briefly hides and shows it to preserve its maximized state. Success requires a visible, non-minimized window out of the foreground and behind the other app windows. If the operation stays blocked after its fallbacks, it returns `focus_blocked`. Windows can deny access to a target (`access_denied`).

Background sorts groups by combined working set and hides system processes by default. System classification considers session, executable location, query access and a small set of Windows process names. A process under the Windows directory is treated as a user app when it has a visible app window in the current session and passes those guards. A group is marked protected when all displayed instances are protected. Name-based close skips protected instances and other sessions.

Graceful close posts `WM_CLOSE` to eligible app windows. A window-row close sends it only to the selected window. Hidden tray and helper windows are skipped. Force close uses `TerminateProcess` and checks current window eligibility for Windows-directory executables. `requested` counts the originally targeted processes, including windowless helpers in a group. `remaining` counts those same process instances still running after an observation period of up to 2.5 seconds. The plugin can serve other requests while observing exits. If an app keeps running, it may show a save prompt or stay in the system tray. The UI keeps Force close available on the affected row where process protection allows it, with a second tap to confirm. When a window disappears while its process remains, the Open tab keeps a dismissible row for that result.

Launch shows a search hint until you type and clears the results when you clear the search field. It indexes the current user's and all users' local Start Menu program shortcuts plus installed packaged apps from AppsFolder. It displays Windows Shell names and searches both those names and the original shortcut filenames. A shortcut that matches an AppsFolder entry by app ID, or by an unambiguous display name when the shortcut has no ID, contributes its search aliases to the packaged result. Search handles the four Turkish I variants alike and ranks exact, prefix, word-prefix and substring matches. The in-memory index refreshes after 60 seconds when queried and can serve the previous index during refresh. Use a fresh result after the plugin restarts. Bare names are resolved through App Paths, local PATH entries and the Windows system directory. The plugin validates full paths and existing files before handing them to the Windows Shell, with the Windows application activation API available for packaged apps. A slow Shell launch can return `launch_pending` while Windows finishes processing it.

## Limits and security

- Any signed-in device on the same RCHub account can launch and close apps with the desktop user's permissions.
- Process-wide close protects system and critical processes, Shell hosts, Explorer, session 0 and other sessions, and the plugin and its parent chain. A verified packaged app window can receive `WM_CLOSE` through Application Frame Host while the shared host remains protected.
- Launch accepts one selector. Command-line arguments, relative paths, UNC and device paths, mapped network drives, URL schemes, unsupported extensions and control characters are rejected. A local shortcut runs its Windows-configured target.
- Responses fit within one 64 KiB protocol line. Open returns up to 96 windows with titles limited to 256 UTF-16 units. Background returns up to 36 groups per page. Launch returns up to 80 hits. Serialization can reduce these limits further. Process pagination reads live snapshots, so totals and ordering can change between pages.
- Icon batches accept up to 16 plugin-issued 32-character lowercase hexadecimal keys. Unknown keys are omitted and clients cannot supply paths. The plugin caches up to 512 entries and runs extraction on two background workers. Icons can fall back to letters if Windows supplies no usable image, a file is on a network drive, or extraction takes longer than three seconds. Images that fit individually but exceed the current response budget are returned as pending.
