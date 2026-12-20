# Changelog

## 0.3.1 - 2026-12-20

- Simplified technical error and status text for end users (Turkish and English).

## 0.3.0

- Added bounded PNG, JPEG and WebP image writes and the `blobMethods` declaration; requires a compatible host.
- Android surface: new Image section with "Choose from gallery" and "Send copied image" (hidden on desktop and web), in Turkish and English.

## 0.2.5

- Added manifest description and localizedDescriptions (requires desktop app 0.1.2).

## 0.2.4

- UI now uses the shared RCHub neutral background palette.

## 0.2.3

- Added a packaged SVG plugin icon; requires an app version with icon support.

## 0.2.2

- Support up to 256 KiB of UTF-8 clipboard text using bounded chunk transfers; incomplete writes never reach the computer clipboard.
- Reinstall the package after removing the previous installation; in-place package updates are not supported.

## 0.2.1

- Localized both UI surfaces in Turkish and English from `window.RCHub.locale`, falling back to English.
- Added `localizedNames` to the manifest: `Pano` / `Clipboard`.
- Localized visible copy, accessibility labels, byte counts and known bridge errors; clipboard text and protocol identifiers are unchanged.
- Installing requires a host that accepts `localizedNames`.
