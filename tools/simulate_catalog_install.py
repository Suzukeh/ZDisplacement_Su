"""カタログの導入手順（download→extract→copy）を、指定したAviUtl2フォルダーで再現する（開発用）。

  py -3 tools/simulate_catalog_install.py <AviUtl2のフォルダー> [--uninstall]

catalog/Suzuke.ZDisplacement_Su.json の installer をそのまま解釈する。
{pluginsDir}=<root>/data/Plugin、{scriptsDir}=<root>/data/Script とみなす。
"""
from __future__ import annotations
import argparse, json, shutil, sys, tempfile, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("aviutl2", type=Path)
    parser.add_argument("--uninstall", action="store_true")
    args = parser.parse_args()
    entry = json.loads((ROOT / "catalog" / "Suzuke.ZDisplacement_Su.json").read_text(encoding="utf-8"))
    archive = ROOT / "dist" / f"ZDisplacement_Su-{entry['latest-version']}.zip"
    data = args.aviutl2 / "data"
    with tempfile.TemporaryDirectory() as temp:
        names = {"{pluginsDir}": str(data / "Plugin"), "{scriptsDir}": str(data / "Script"), "{tmp}": temp}

        def expand(text: str) -> Path:
            for key, value in names.items():
                text = text.replace(key, value)
            return Path(text)

        steps = entry["installer"]["uninstall" if args.uninstall else "install"]
        for step in steps:
            action = step["action"]
            if action == "download":
                continue  # GitHubの代わりに dist/ のzipを使う
            if action == "extract":
                with zipfile.ZipFile(archive) as zf:
                    zf.extractall(temp)
            elif action == "copy":
                source, folder = expand(step["from"]), expand(step["to"])
                folder.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, folder / source.name)
                print("copy", source.relative_to(temp), "->", folder.relative_to(args.aviutl2))
            elif action == "delete":
                path = expand(step["path"])
                path.unlink(missing_ok=True)
                print("delete", path.relative_to(args.aviutl2))
            else:
                raise SystemExit(f"未対応の手順: {action}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
