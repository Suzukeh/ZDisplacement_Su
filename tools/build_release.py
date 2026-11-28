"""配布zipとAviUtl2カタログ用データを作る（開発用。利用者の実行環境には不要）。

  py -3 tools/build_release.py --model <depth-anything-v2-small.onnx> \n      --vda-dir <tools/export_vda_onnx.py の出力フォルダー> [--skip-build]

1. `cargo build --release` で .aux2 と推論ワーカーを作る（--skip-build で省略）
2. build/pkg/ に配布構成を組み、dist/ZDisplacement_Su-v<版>.zip を作る
3. 導入先ファイルの XXH3_128 を計算し、catalog/ の JSON（確認用・index用・GUI貼り付け用）を書く

モデルは同梱するが、リポジトリには入れない（標準モード99MB、動画用モード126MB）。SHA-256 を照合してから詰める
（動画用モードの期待値は tools/vda_models.json）。
DirectML.dll は ort クレートがビルド時に target/release へ置く再頒布版を、SHA-256 を照合して詰める。
必要なもの: Rust、Python 3、`xxhash`（pip）。
"""
from __future__ import annotations
import argparse, datetime, hashlib, json, os, shutil, subprocess, sys, tomllib, zipfile
from pathlib import Path

import xxhash

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / "build" / "pkg"
DIST = ROOT / "dist"
CATALOG = ROOT / "catalog"
PACKAGE_ID = "Suzuke.ZDisplacement_Su"
MODEL_FILE = "depth-anything-v2-small.onnx"
MODEL_SHA256 = "afb6a5c28f3b6bf1618c6e43f02073ef9dfdc70e937502d51603e57b0a1df10c"
# NuGet `Microsoft.AI.DirectML` 1.15.4 の bin/x64-win/DirectML.dll と同一。ort を更新して
# 版が変わったら、licenses/DirectML-*.txt と併せて差し替える。
DIRECTML_SHA256 = "9c9e6d822561c6c41b90e6994b3e8857cf1d66dbfb1e0c4c799c7c89b4e92da1"
PLUGIN_DIR = "Plugin/ZDisplacement_Su"
SCRIPT_DIR = "Script"
PLUGINS = "{pluginsDir}/ZDisplacement_Su"
SCRIPTS = "{scriptsDir}/ZDisplacement_Su"
# 動画用モード（VDA Small）の ONNX と共有重み。名前と SHA-256 は書き出しスクリプトが固定する。
VDA_FILES = json.loads((ROOT / "tools" / "vda_models.json").read_text(encoding="utf-8"))["files"]
VDA_DIR = f"{PLUGIN_DIR}/models/vda"
VDA_TARGETS = [f"{VDA_DIR}/{name}" for name in sorted(VDA_FILES)]

# zip内のパス -> カタログでの導入先
INSTALL = {
    f"{PLUGIN_DIR}/depth_map_su.aux2": PLUGINS,
    f"{PLUGIN_DIR}/depth_map_worker.exe": PLUGINS,
    f"{PLUGIN_DIR}/DirectML.dll": PLUGINS,
    f"{PLUGIN_DIR}/models/{MODEL_FILE}": PLUGINS + "/models",
    **{path: PLUGINS + "/models/vda" for path in VDA_TARGETS},
    f"{PLUGIN_DIR}/licenses/Video-Depth-Anything-NOTICE.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/README.md": PLUGINS,
    f"{PLUGIN_DIR}/LICENSE": PLUGINS,
    f"{PLUGIN_DIR}/THIRD_PARTY_LICENSES.md": PLUGINS,
    f"{PLUGIN_DIR}/licenses/Apache-2.0.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/licenses/onnxruntime-LICENSE.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/licenses/onnxruntime-ThirdPartyNotices.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/licenses/rust-crates.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/licenses/DirectML-LICENSE.txt": PLUGINS + "/licenses",
    f"{PLUGIN_DIR}/licenses/DirectML-ThirdPartyNotices.txt": PLUGINS + "/licenses",
    f"{SCRIPT_DIR}/Z変位_Su.anm2": SCRIPTS,
    f"{SCRIPT_DIR}/深度マップ_Su.obj2": SCRIPTS,
}
# 更新判定に使う主要ファイル（ライセンス文書は除く）
HASHED = [
    f"{PLUGIN_DIR}/depth_map_su.aux2",
    f"{PLUGIN_DIR}/depth_map_worker.exe",
    f"{PLUGIN_DIR}/DirectML.dll",
    f"{PLUGIN_DIR}/models/{MODEL_FILE}",
    *VDA_TARGETS,
    f"{SCRIPT_DIR}/Z変位_Su.anm2",
    f"{SCRIPT_DIR}/深度マップ_Su.obj2",
]


def build_env() -> dict[str, str]:
    """配布バイナリに作業者のユーザー名・フォルダーのパスを残さないよう、rustc の
    --remap-path-prefix で実行時のパスを固定の接頭辞に置き換える。パスは実行環境から組み立て、
    リポジトリには個人のパスを書かない（.cargo/config.toml は使わない）。"""
    cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    rustup_home = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    remaps = [(cargo_home, "/cargo"), (rustup_home, "/rustup"), (ROOT, "/src")]
    flags = [f"--remap-path-prefix={source}={target}" for source, target in remaps]
    env = dict(os.environ)
    # CARGO_ENCODED_RUSTFLAGS は区切りに 0x1f を使うので、パスに空白があっても安全。
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    return env


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def catalog_path(zip_path: str) -> str:
    return INSTALL[zip_path] + "/" + zip_path.rsplit("/", 1)[1]


def entry(version: str, hashes: dict[str, str], notes: dict) -> dict:
    install = [{"action": "download"}, {"action": "extract"}]
    install += [{"action": "copy", "from": "{tmp}/" + src, "to": dst} for src, dst in INSTALL.items()]
    uninstall = [{"action": "delete", "path": catalog_path(src)} for src in INSTALL]
    return {
        "id": PACKAGE_ID,
        "name": "Z変位_Su",
        "type": "スクリプト",
        "summary": notes["summary"],
        "description": "https://raw.githubusercontent.com/Suzukeh/ZDisplacement_Su/main/README.md",
        "author": "Suzuke",
        "repoURL": "https://github.com/Suzukeh/ZDisplacement_Su",
        "latest-version": version,
        "licenses": [{"type": "MIT", "isCustom": False,
                      "copyrights": [{"years": "2026", "holder": "Suzuke"}], "licenseBody": None}],
        "tags": notes["tags"],
        "dependencies": [],
        "images": [{"thumbnail": f"./image/{PACKAGE_ID}_thumbnail.webp",
                    "infoImg": [f"./image/{PACKAGE_ID}_preview.webp"]}],
        "installer": {
            "source": {"github": {"owner": "Suzukeh", "repo": "ZDisplacement_Su",
                                  "pattern": "^ZDisplacement_Su-v.*\\.zip$"}},
            "install": install,
            "uninstall": uninstall,
        },
        "version": [{
            "version": version,
            "release_date": datetime.date.today().isoformat(),
            "file": [{"path": catalog_path(p), "XXH3_128": hashes[p]} for p in HASHED],
        }],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True, type=Path)
    parser.add_argument("--vda-dir", required=True, type=Path)
    parser.add_argument("--skip-build", action="store_true")
    args = parser.parse_args()
    version = "v" + tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if sha256(args.model) != MODEL_SHA256:
        raise SystemExit(f"モデルのSHA-256が一致しません: {args.model}")
    for name, expected in VDA_FILES.items():
        path = args.vda_dir / name
        if not path.is_file() or sha256(path) != expected:
            raise SystemExit(f"動画用モードのモデルが無いか、SHA-256が一致しません: {path}")
    if not args.skip_build:
        subprocess.run(["cargo", "build", "--release", "--locked",
                        "-p", "depth-map-su", "-p", "depth-map-worker"], cwd=ROOT, check=True,
                       env=build_env())
    release = ROOT / "target" / "release"
    aux = release / "depth_map_su.dll"
    if b"selftest_plan" in aux.read_bytes():
        raise SystemExit("検証用（selftest）ビルドです。配布ビルドで作り直してください")
    directml = release / "DirectML.dll"
    if sha256(directml) != DIRECTML_SHA256:
        raise SystemExit(f"DirectML.dll のSHA-256が一致しません: {directml}")

    if BUILD.exists():
        shutil.rmtree(BUILD)
    sources = {
        f"{PLUGIN_DIR}/depth_map_su.aux2": aux,
        f"{PLUGIN_DIR}/depth_map_worker.exe": release / "depth_map_worker.exe",
        f"{PLUGIN_DIR}/DirectML.dll": directml,
        f"{PLUGIN_DIR}/models/{MODEL_FILE}": args.model,
        **{f"{VDA_DIR}/{name}": args.vda_dir / name for name in VDA_FILES},
        f"{PLUGIN_DIR}/README.md": ROOT / "README.md",
        f"{PLUGIN_DIR}/LICENSE": ROOT / "LICENSE",
        f"{PLUGIN_DIR}/THIRD_PARTY_LICENSES.md": ROOT / "THIRD_PARTY_LICENSES.md",
        f"{SCRIPT_DIR}/Z変位_Su.anm2": ROOT / "Script" / "Z変位_Su.anm2",
        f"{SCRIPT_DIR}/深度マップ_Su.obj2": ROOT / "Script" / "深度マップ_Su.obj2",
    }
    for name in ("Apache-2.0.txt", "onnxruntime-LICENSE.txt",
                 "onnxruntime-ThirdPartyNotices.txt", "rust-crates.txt",
                 "DirectML-LICENSE.txt", "DirectML-ThirdPartyNotices.txt",
                 "Video-Depth-Anything-NOTICE.txt"):
        sources[f"{PLUGIN_DIR}/licenses/{name}"] = ROOT / "licenses" / name
    assert set(sources) == set(INSTALL), "INSTALL と配布物の一覧が一致しません"
    for target, source in sources.items():
        destination = BUILD / target
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)

    DIST.mkdir(exist_ok=True)
    archive = DIST / f"ZDisplacement_Su-{version}.zip"
    archive.unlink(missing_ok=True)
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zf:
        for path in sorted(BUILD.rglob("*")):
            arcname = path.relative_to(BUILD).as_posix()
            if path.is_dir():
                zf.write(path, arcname + "/", compress_type=zipfile.ZIP_STORED)
            else:
                zf.write(path, arcname)
    hashes = {p: xxhash.xxh3_128_hexdigest((BUILD / p).read_bytes()) for p in HASHED}

    notes = json.loads((CATALOG / "notes.json").read_text(encoding="utf-8"))
    data = entry(version, hashes, notes)
    CATALOG.mkdir(exist_ok=True)
    dump = lambda value: json.dumps(value, ensure_ascii=False, indent=2) + "\n"
    (CATALOG / f"{PACKAGE_ID}.json").write_text(dump(data), encoding="utf-8")
    (CATALOG / f"{PACKAGE_ID}.index.json").write_text(dump([data]), encoding="utf-8")
    # カタログアプリの新規登録画面は空の direct を下地にするため、null で打ち消す（3DGS_Suで確認済み）。
    gui = json.loads(json.dumps(data))
    gui["installer"]["source"]["direct"] = None
    (CATALOG / f"{PACKAGE_ID}.gui-import.json").write_text(dump([gui]), encoding="utf-8")

    print(f"{archive.relative_to(ROOT)}  {archive.stat().st_size:,} bytes  sha256={sha256(archive)}")
    for path, value in hashes.items():
        print(f"  {path}: {value}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
