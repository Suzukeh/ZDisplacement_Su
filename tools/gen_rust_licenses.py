"""配布バイナリに含まれるRustクレートのライセンス全文を licenses/rust-crates.txt にまとめる。

`cargo metadata` で depth-map-su（.aux2）と depth-map-worker（.exe）から通常依存だけをたどり、
各クレートのソースにある LICENSE* / COPYING* / NOTICE* を連結する。
ライセンスファイルを同梱していないクレートは、SPDX表記と出典URLだけを記す。

使い方: py -3 tools/gen_rust_licenses.py
"""
from __future__ import annotations
import json, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "licenses" / "rust-crates.txt"
ROOTS = {"depth-map-su", "depth-map-worker"}
TARGET = "x86_64-pc-windows-msvc"


def main() -> int:
    raw = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
        cwd=ROOT, capture_output=True, text=True, encoding="utf-8", check=True,
    ).stdout
    meta = json.loads(raw)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    workspace = set(meta["workspace_members"])

    # 通常依存（build/dev を除く）だけをたどる。build依存はバイナリに入らない。
    stack = [pid for pid in workspace if packages[pid]["name"] in ROOTS]
    seen: set[str] = set()
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                stack.append(dep["pkg"])

    crates = sorted((packages[p] for p in seen if p not in workspace),
                    key=lambda p: (p["name"], p["version"]))
    parts = [
        "Rust crates linked into depth_map_su.aux2 / depth_map_worker.exe",
        f"Generated from Cargo.lock by tools/gen_rust_licenses.py ({len(crates)} crates).",
        "",
    ]
    missing = []
    for package in crates:
        folder = Path(package["manifest_path"]).parent
        files = sorted(
            f for f in folder.iterdir()
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE"))
        )
        # 埋め込みフォント（epaint_default_fonts など）は fonts/ にフォントごとのライセンスを置いている。
        fonts = folder / "fonts"
        if fonts.is_dir():
            files += sorted(f for f in fonts.iterdir() if f.suffix.lower() == ".txt")
        header = f"{package['name']} {package['version']} - {package.get('license') or 'see repository'}"
        source = package.get("repository") or f"https://crates.io/crates/{package['name']}"
        parts += ["=" * 78, header, source, "=" * 78]
        if not files:
            missing.append(header)
            parts += ["(No license file is shipped in the crate package. "
                      "The SPDX expression above applies; see the repository.)", ""]
        for file in files:
            parts += [f"--- {file.name} ---", file.read_text(encoding="utf-8", errors="replace").rstrip(), ""]
    # ライセンスファイルを同梱しないクレートの扱い。二重ライセンス（MIT OR Apache-2.0）は
    # Apache-2.0 を選び、全文は licenses/Apache-2.0.txt に置く。BSL-1.0 は実行形式のみの
    # 配布では表示義務がない（同ライセンス第2段落）。
    parts += ["=" * 78, "Crates without a bundled license file", "=" * 78,
              "Crates licensed \"MIT OR Apache-2.0\" or \"Apache-2.0\" above are distributed under",
              "the Apache License 2.0; its full text is in licenses/Apache-2.0.txt.",
              "clipboard-win (BSL-1.0) requires no notice for machine-executable object code.", ""]
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text("\n".join(parts) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(crates)} crates -> {OUTPUT.relative_to(ROOT)}")
    if missing:
        print("license file not shipped:", *missing, sep="\n  ")
    return 0


if __name__ == "__main__":
    sys.exit(main())
