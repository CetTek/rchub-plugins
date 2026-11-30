#!/usr/bin/env python3
"""Build and package the Windows x86-64 App Manager plugin."""
import json
import platform
import re
import subprocess
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAX_UI_BYTES = 32 * 1024


def compact_index(html):
    # Only touch these inline code blocks. Leave all markup byte-for-byte.
    for pattern in (
        rb'^  <style>(\r?\n.*?\r?\n)  </style>(?=\r?\n</head>)',
        rb'^  <script>(\r?\n.*?\r?\n)  </script>(?=\r?\n</body>\r?\n</html>(?:\r?\n)?\Z)',
    ):
        match = re.search(pattern, html, re.MULTILINE | re.DOTALL)
        if match is None:
            continue
        start, end = match.span(1)
        code = html[start:end]
        # Decline blocks with templates, string continuations or raw-text markers.
        if re.search(rb'\x60|\\[\r\n]|</?(?:script|style)|<!--', code, re.IGNORECASE):
            continue
        # Preserve token and line-comment boundaries, including JavaScript ASI.
        code = re.sub(rb'(?m)^[ \t]+', b'', code.replace(b'\r\n', b'\n'))
        code = re.sub(rb'\n{2,}', b'\n', code)
        html = html[:start] + code + html[end:]
    return html


def main():
    if platform.system() != 'Windows' or platform.machine().lower() not in ('amd64', 'x86_64'):
        raise SystemExit('Only Windows x86-64 hosts are supported.')
    entry = 'bin/rchub-apps-plugin.exe'
    manifest = {
        "id": "rchub.apps",
        "name": "App Manager",
        "localizedNames": {"tr": "Uygulama Yöneticisi", "en": "App Manager"},
        "description": "Manage windows and processes, and launch apps on your PC.",
        "localizedDescriptions": {
            "tr": "Bilgisayarınızdaki pencereleri ve işlemleri yönetin, uygulama başlatın.",
            "en": "Manage windows and processes, and launch apps on your PC.",
        },
        "version": "0.1.0",
        "icon": "ui/icon.svg",
        "protocol": 2,
        "entrypoints": {"windows-x86_64": entry},
        "ui": {"desktop": "ui/desktop/index.html", "android": "ui/android/index.html"},
    }
    index = compact_index((HERE / 'ui' / 'index.html').read_bytes())
    for surface in manifest['ui']:
        if len(index) > MAX_UI_BYTES:
            raise SystemExit(
                f'UI bundle for {surface} is too large: '
                f'{len(index)} bytes unpacked (limit {MAX_UI_BYTES} bytes).'
            )

    info = subprocess.check_output(['rustc', '-vV'], text=True)
    host = next((line[6:] for line in info.splitlines() if line.startswith('host: ')), None)
    if not host or not host.startswith('x86_64-') or 'windows' not in host:
        raise SystemExit('The Rust host must target Windows x86-64.')
    target = HERE / 'target'
    subprocess.run(
        [
            'cargo', 'build', '--release', '--target', host,
            '--target-dir', str(target), '--manifest-path', str(HERE / 'Cargo.toml'),
        ],
        check=True,
    )
    destination = HERE / 'apps-plugin-windows-x86_64.zip'
    with zipfile.ZipFile(destination, 'w', compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr('manifest.json', json.dumps(manifest, ensure_ascii=False))
        archive.write(HERE / 'ui' / 'icon.svg', 'ui/icon.svg')
        archive.write(target / host / 'release' / 'rchub-apps-plugin.exe', entry)
        for path in manifest['ui'].values():
            archive.writestr(path, index)
    print(destination)


if __name__ == '__main__':
    try:
        main()
    except (OSError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        print(f'Packaging failed: {error}', file=sys.stderr)
        sys.exit(1)
