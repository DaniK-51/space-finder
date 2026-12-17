#!/usr/bin/env python3
"""Generate licenses/ThirdParty-Licenses.txt for the SpaceFinder distribution.

Collects license texts of every dependency crate from the cargo registry
sources, plus the bundled Noto Sans Symbols 2 font license. Run after changing
dependencies and commit the result:

    python3 scripts/gen_licenses.py
"""
import glob
import json
import os
import subprocess

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "licenses", "ThirdParty-Licenses.txt")


def main() -> None:
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--offline"],
            cwd=ROOT,
            text=True,
        )
    )
    own = set(meta["workspace_members"])

    crates = []
    for pkg in meta["packages"]:
        if pkg["id"] in own:
            continue
        crates.append(
            (
                pkg["name"],
                pkg["version"],
                pkg.get("license") or "see license files below",
                os.path.dirname(pkg["manifest_path"]),
            )
        )
    crates.sort()

    parts = [
        "THIRD-PARTY LICENSE NOTICES",
        "=" * 72,
        "",
        "SpaceFinder bundles the third-party components listed below.",
        "Each component remains under its own license.",
        "",
    ]
    for name, version, license_id, path in crates:
        parts.append("=" * 72)
        parts.append(f"{name} {version}")
        parts.append(f"License: {license_id}")
        parts.append("")
        found = False
        for pattern in ("LICENSE*", "LICENCE*", "COPYING*", "NOTICE*"):
            for file in sorted(glob.glob(os.path.join(path, pattern))):
                if not os.path.isfile(file):
                    continue
                found = True
                parts.append(f"--- {os.path.basename(file)} ---")
                with open(file, encoding="utf-8", errors="replace") as fh:
                    parts.append(fh.read().strip())
                parts.append("")
        if not found:
            parts.append(
                "(no license file ships with this crate; see the SPDX identifier above)"
            )
            parts.append("")

    font_license = os.path.join(ROOT, "src", "fonts", "OFL.txt")
    parts.append("=" * 72)
    parts.append("Noto Sans Symbols 2 (bundled font, src/fonts/)")
    parts.append("License: SIL Open Font License 1.1")
    parts.append("")
    with open(font_license, encoding="utf-8") as fh:
        parts.append("--- OFL.txt ---")
        parts.append(fh.read().strip())
    parts.append("")

    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8") as fh:
        fh.write("\n".join(parts))
    print(f"wrote {OUT} ({len(crates)} crates)")


if __name__ == "__main__":
    main()
