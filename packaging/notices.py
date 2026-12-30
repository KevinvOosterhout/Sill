"""Write the attribution file installed alongside Sill on every desktop."""

import json
from pathlib import Path
import subprocess
import sys


def build():
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"]
    ))
    lines = [Path("THIRD_PARTY.md").read_text(encoding="utf-8"), "Dependency inventory"]
    # Share identical license texts without merging distinct copyright notices.
    notices = {}

    def add(name, path):
        text = path.read_text(encoding="utf-8-sig").strip()
        if text:
            notices.setdefault(text, []).append(name)

    for path in sorted(Path("LICENSES").glob("*.txt")):
        add(path.stem, path)
    add("JetBrains Mono", Path("assets/fonts/OFL.txt"))
    for package in metadata["packages"]:
        name = package["name"]
        if name == "sill":
            continue
        label = f"{name} {package['version']}"
        license_id = package["license"]
        if not license_id:
            raise ValueError(f"Review license for {label}")
        lines.append(f"{label} | {license_id} | {package['repository'] or ''}")
        root = Path(package["manifest_path"]).parent
        files = [p for p in root.iterdir() if p.is_file() and p.name.lower().startswith(
            ("licen", "copying", "notice", "unlicense", "copyright")
        )]
        if name == "epaint_default_fonts":
            files.extend((root / "fonts").glob("*.txt"))
        if not files:
            # A number of workspace crates omit the repository-level license.
            if "Apache-2.0" in license_id:
                files.append(Path("vendor/eframe/LICENSE-APACHE"))
            elif "objc2" in (package["repository"] or ""):
                files.append(Path("LICENSES/objc2-MIT.txt"))
            elif name == "clipboard-win":
                files.append(Path("LICENSES/Boost-1.0.txt"))
            elif name == "malloc_buf":
                files.append(Path("LICENSES/malloc_buf-MIT.txt"))
            elif name in {"block", "dispatch"}:
                # These crates include author metadata and an MIT declaration.
                # Reuse the grant without another crate's copyright line.
                mit = Path("LICENSES/malloc_buf-MIT.txt").read_text(encoding="utf-8")
                grant = mit[mit.index("Permission is hereby"):].strip()
                notices.setdefault(grant, []).append(
                    label + " (MIT), " + ", ".join(package["authors"])
                )
            elif license_id != "CC0-1.0":
                raise ValueError(f"Missing license text for {label}")
        for path in sorted(files):
            add(f"{label} ({path.name})", path)

    for text, credits in notices.items():
        lines.extend(["", " / ".join(credits), "", text])
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    Path(sys.argv[1]).write_text(build(), encoding="utf-8")
