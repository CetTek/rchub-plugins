# Changelog

## 0.1.1 - 2026-12-20

- Simplified technical error and status text for end users (Turkish and English).

## [0.1.0]

- Added window controls and grouped process management with system filtering and process identity checks.
- Added installed app search and launch by app ID, executable name or full local path.
- Added a Turkish and English interface shared by desktop and Android.
- Fixed long rows and action wrapping on narrow screens, window focus handoff and minimized foreground reporting.
- Recognized Windows accessories with app windows as user processes and indexed localized Shell names alongside original shortcut filenames.
- Added bounded activation fallbacks for Bring to front, including a minimize and restore fallback that preserves maximized windows.
- Close now reports whether the targeted processes exited and keeps Force close available when an app stays running.
- Launch waits for a search term, and Open keeps rows in process name and window ID order across window state changes.
- Fixed Send to back under the foreground lock by sharing the focus escalation and returning the target to the bottom without activating it when a handoff fails.
- Reduced packaged UI size for desktop and Android and added a check for the 32 KiB per-surface limit.
- Added Windows app icons to Open, Background and Launch with letter fallbacks and asynchronous loading.
- Removed the Windows shortcut arrow from Launch icons by extracting the shortcut's configured icon or its target icon.
