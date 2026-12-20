# Changelog

## 0.3.1 - 2026-12-20

- Simplified technical error and status text for end users (Turkish and English).

## 0.3.0

- Added **sleep** and **hibernate** actions (`power.execute` now accepts `lock`, `sleep`, `hibernate`, `restart`, `shutdown`).
- Hibernate runs `shutdown.exe /h`; sleep runs `rundll32.exe powrprof.dll,SetSuspendState 0,1,0`. Neither has an OS-side delay (`/h` cannot be combined with `/t`), so, like lock, an optional delay (0..86400 s) is timed by the plugin and is lost if the plugin stops.
- Pending status/cancel and the `operation_conflict` rule (a pending shutdown/restart blocks lock/sleep/hibernate) cover the new actions.
- Both UI surfaces gained Sleep and Hibernate cards, localized in Turkish and English.

## 0.2.4

- Added manifest description and localizedDescriptions (requires desktop app 0.1.2).

## 0.2.3

- UI now uses the shared RCHub neutral background palette.

## 0.2.2

- Added a packaged SVG plugin icon; requires an app version with icon support.

## Unreleased

- Added regression coverage for rejecting lock requests while a shutdown or restart is pending, without running power commands.

## 0.2.1

- Localized both UI surfaces in Turkish and English from `window.RCHub.locale`, falling back to English.
- Added `localizedNames` to the manifest: `Güç Seçenekleri` / `Power Options`.
- Localized visible copy, confirmation dialogs, pending-operation durations, accessibility labels and known bridge errors; action identifiers and request fields are unchanged.
- Installing requires a host that accepts `localizedNames`.
