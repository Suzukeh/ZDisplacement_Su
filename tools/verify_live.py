"""検証用の AviUtl2 で、配布zipの導入 → 解析 → 配置までを組み合わせごとに確認する（開発用）。

  py -3 tools/verify_live.py --aviutl2 <検証用AviUtl2のフォルダー> --out <出力先> \
      [--image <静止画>] [--video <動画>] [--lwinput <lwinput.aui2>] [--selftest-aux2 <aux2>]

先に tools/build_release.py で dist/ のzipと catalog/ を作っておく。手順は次のとおり。
  1. tools/simulate_catalog_install.py で導入する
  2. aux2 を selftest 版に差し替える（--selftest-aux2 が無ければ target/selftest へビルドする。
     終了時に配布版へ戻す）
  3. 素材×組み合わせ（標準/動画用 × CPU/GPU、動画用は解像度 自動/標準）ごとに本体を起動し、
     「素材を置く → 対象 → 解析 → 完了 → 配置 → dump」を実行して終了する
     `*-gpu-fail` は本体を DEPTH_MAP_DML_DEVICE_ID=99 で起動して GPU を失敗させ、
     解析がエラーで止まって status.json に案内が出ることと、「CPUで再実行」で完了することを確かめる
  4. <出力先>/summary.json と summary.md にまとめる。画像の中身は読まない

本体の ERROR 行数は、実行中に data/Log へ増えたファイルから数える。本体の既定の設定
（aviutl2.ini の FileLogLevel=4）では ERROR が出たときだけファイルが作られるので、
ログが無ければ0行になる。FileLogLevel を5以上にしている本体では数えられない。

安全のため、操作する対象は --aviutl2 のフォルダーにある実行ファイルから起動したプロセスだけ。
そのフォルダーの本体がすでに起動している場合は何もせずに終了する。実際のマウス・キー入力は
送らない（確認ダイアログのボタンへウィンドウメッセージを送る）。
動画素材の読み込みには入力プラグイン（L-SMASH Works の lwinput.aui2 等）が必要で、導入先に
無ければ --lwinput で指定したファイルを data/Plugin へコピーする。
終了コード: 全件OKなら0、NGがあれば1。
"""
from __future__ import annotations
import argparse, ctypes, ctypes.wintypes as wt, json, os, shutil, subprocess, sys, time
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
PLUGIN = Path("data/Plugin/ZDisplacement_Su")
AUX2 = "depth_map_su.aux2"
WORKER = "depth_map_worker.exe"
# (名前, モード, 装置, 動画用モードの解像度)
COMBOS = [
    ("standard-cpu", "standard", "cpu", None),
    ("standard-gpu", "standard", "gpu", None),
    ("video-cpu-auto", "video", "cpu", "auto"),
    ("video-cpu-standard", "video", "cpu", "standard"),
    ("video-gpu-auto", "video", "gpu", "auto"),
    ("video-gpu-standard", "video", "gpu", "standard"),
    ("standard-gpu-fail", "standard", "gpu", None),
    ("video-gpu-fail", "video", "gpu", "auto"),
]
EXTRA_COMBOS = [("video-gpu-high", "video", "gpu", "high"), ("video-cpu-high", "video", "cpu", "high")]
OUTPUT_LAYER = 2
HIGH_FREE_VRAM_MB = 6 * 1024
# `*-gpu-fail` で存在しないアダプター番号を指定し、DirectML の初期化を失敗させる。
MISSING_ADAPTER = "99"
GPU_GUIDE = "GPUでの解析に失敗しました"


def processes(root: Path) -> list[dict]:
    """root 配下の実行ファイルで動いている aviutl2 / depth_map_worker（スレッド数付き）。"""
    script = (
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8;"
        "Get-Process aviutl2,depth_map_worker -ErrorAction SilentlyContinue | ForEach-Object "
        "{ [pscustomobject]@{pid=$_.Id; path=$_.Path; threads=$_.Threads.Count} } | ConvertTo-Json -Compress"
    )
    out = subprocess.run(["powershell", "-NoProfile", "-Command", script],
                         capture_output=True, text=True, encoding="utf-8").stdout.strip()
    if not out:
        return []
    rows = json.loads(out)
    rows = rows if isinstance(rows, list) else [rows]
    prefix = str(root.resolve()).lower().rstrip("\\") + "\\"
    return [r for r in rows if (r.get("path") or "").lower().startswith(prefix)]


def alive(root: Path) -> list[dict]:
    """スレッド数0の残骸を除いた、実際に動いているプロセス。"""
    return [r for r in processes(root) if r["threads"] > 0]


# ---- 本体のダイアログ（指定した pid のものだけ） ----

user32 = ctypes.WinDLL("user32", use_last_error=True)
CALLBACK = ctypes.WINFUNCTYPE(ctypes.c_bool, wt.HWND, wt.LPARAM)
BM_CLICK, WM_CLOSE, GW_OWNER = 0x00F5, 0x0010, 4


def window_text(hwnd, getter) -> str:
    buffer = ctypes.create_unicode_buffer(512)
    getter(hwnd, buffer, 512)
    return buffer.value


def windows_of(pid: int) -> list[tuple[int, str]]:
    found = []

    def callback(hwnd, _):
        owner = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            found.append((hwnd, window_text(hwnd, user32.GetClassNameW)))
        return True

    user32.EnumWindows(CALLBACK(callback), 0)
    return found


def answer_dialogs(pid: int, closing: bool) -> None:
    """信頼確認は「信頼」を選ぶ。終了中の保存確認は「いいえ」、それ以外は閉じる。"""
    for hwnd, cls in windows_of(pid):
        if cls != "#32770":
            continue
        buttons = []

        def callback(child, _):
            if window_text(child, user32.GetClassNameW) == "Button":
                buttons.append((user32.GetDlgCtrlID(child), window_text(child, user32.GetWindowTextW), child))
            return True

        user32.EnumChildWindows(hwnd, CALLBACK(callback), 0)
        choices = [lambda i, t: "信頼" in t]
        if closing:
            choices.append(lambda i, t: i == 7 or "いいえ" in t or "保存しない" in t)  # IDNO
        choices += [lambda i, t: i == 2, lambda i, t: t.strip().upper() == "OK"]  # IDCANCEL
        for matches in choices:
            target = next((h for i, t, h in buttons if matches(i, t)), None)
            if target is not None:
                user32.PostMessageW(target, BM_CLICK, 0, 0)
                break


def close_host(process: subprocess.Popen, root: Path) -> bool:
    """起動した本体を閉じる。強制終了が必要だった場合は True。"""
    # 閉じる要求は主ウィンドウだけに送る（子画面や内部の窓にも送ると本体が終了しなかった）。
    for hwnd, cls in windows_of(process.pid):
        if cls == "aviutl2Manager" and not user32.GetWindow(hwnd, GW_OWNER):
            user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
    deadline = time.time() + 40
    while time.time() < deadline:
        if process.poll() is not None or not any(r["pid"] == process.pid for r in alive(root)):
            return False
        answer_dialogs(process.pid, closing=True)
        time.sleep(1)
    process.kill()
    return True


# ---- 1回分 ----

def read_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def error_lines(logs: list[Path]) -> list[str]:
    lines = []
    for log in logs:
        lines += [line[:300] for line in log.read_text(encoding="utf-8", errors="replace").splitlines()
                  if "[ERROR]" in line]
    return lines


def check_gpu_failure(job_dir: Path | None, first_status: str, shown: str) -> list[str]:
    """GPUで失敗した1回目のジョブと、そのときの状態表示を確かめる。"""
    problems = []
    for label, text in (("状態表示", first_status), ("status.json", shown)):
        if GPU_GUIDE not in text or "CPU に切り替えて" not in text:
            problems.append(f"{label}に案内が無い: {text[:200]}")
    if job_dir is None:
        return problems + ["失敗したジョブが無い"]
    progress = read_json(job_dir / "progress.json") or {}
    if (progress.get("status"), progress.get("stage")) != ("error", "gpu_failed"):
        problems.append(f"progress が {progress.get('status')} / {progress.get('stage')}")
    for name in ("result.json", "raw", "depth"):
        if (job_dir / name).exists():
            problems.append(f"失敗したジョブに {name} が残っている")
    return problems


def run_case(args, combo, material: str, media: Path) -> dict:
    name, mode, device, resolution = combo
    fail = name.endswith("-gpu-fail")
    root: Path = args.aviutl2
    case = args.out / "runs" / f"{material}-{name}"
    if case.exists():
        shutil.rmtree(case)
    settings, maps = case / "settings", case / "maps"
    settings.mkdir(parents=True)
    # worker / model を空にすると、プラグインは導入先に同梱したものを使う。
    (settings / "settings.json").write_text(json.dumps({
        "worker": "", "model": "", "video_model": "", "cache_root": str(maps),
        "apply_effects": True, "output_layer": OUTPUT_LAYER, "device": device, "mode": mode,
        "video_resolution": resolution or "auto",
    }), encoding="utf-8")
    length = args.image_frames if material == "image" else args.video_frames
    add = f"add_media:{media}" + (f"|len={length}" if length else "")
    ticks = int(args.timeout / 0.15)
    steps = ["wait_ticks:20", add, "wait_object:0,0", "target_at:0,0", "start",
             f"wait_idle:{ticks}", "status", "dump"]
    if fail:
        # 失敗の表示を status.json で読めるように少し待ってから、「CPUで再実行」を押した扱いにする。
        steps[-1:-1] = ["wait_ticks:20", "retry_cpu", f"wait_idle:{ticks}", "status"]
    (settings / "selftest_plan.json").write_text(json.dumps({"steps": steps}), encoding="utf-8")

    log_dir = root / "data" / "Log"
    before = set(log_dir.glob("*.log"))
    env = {**os.environ, "DEPTHMAP_SETTINGS_DIR": str(settings)}
    env.pop("DEPTH_MAP_DML_DEVICE_ID", None)
    if fail:
        env["DEPTH_MAP_DML_DEVICE_ID"] = MISSING_ADAPTER
    record = {"material": material, "combo": name, "requested": {
        "mode": mode, "device": device, "resolution": resolution}}
    started = time.time()
    process = subprocess.Popen([str(root / "aviutl2.exe")], cwd=str(root), env=env,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    problems = []
    outcome = None
    shown = ""  # status.json に出た GPU 失敗の案内
    try:
        while True:
            text = str((read_json(settings / "status.json") or {}).get("status", ""))
            if GPU_GUIDE in text:
                shown = text
            outcome = read_json(settings / "selftest_result.json")
            if outcome and outcome.get("finished"):
                break
            if process.poll() is not None:
                problems.append("本体が途中で終了した")
                break
            if time.time() - started > args.timeout + 120:
                problems.append("時間切れ")
                break
            answer_dialogs(process.pid, closing=False)
            time.sleep(1)
    except BaseException:
        process.kill()  # 中断しても、起動した本体は残さない
        raise
    record["forced_kill"] = close_host(process, root)
    time.sleep(3)
    record["exit_code"] = process.poll()
    leftover = alive(root)
    record["leftover_processes"] = [Path(r["path"]).name for r in leftover]
    for row in leftover:  # 次の回に影響しないよう、この導入先のプロセスだけを終了する
        subprocess.run(["taskkill", "/PID", str(row["pid"]), "/F"], capture_output=True)
    record["total_seconds"] = round(time.time() - started, 1)

    steps_result = (outcome or {}).get("steps", [])
    problems += [f"{s['step']}: {s['detail'][:200]}" for s in steps_result if not s["ok"]]
    if len(steps_result) != len(steps):
        problems.append(f"手順が {len(steps_result)}/{len(steps)} までしか実行されていない")
    statuses = [s["detail"] for s in steps_result if s["step"] == "status"]
    record["status"] = statuses[-1] if statuses else None

    jobs = sorted(maps.glob("map-*"))
    job_dir = jobs[-1] if jobs else None
    if fail:
        record["gpu_failure_status"] = shown
        failed = jobs[0] if len(jobs) == 2 else None
        problems += check_gpu_failure(failed, statuses[0] if statuses else "", shown)
        record["gpu_failure_progress"] = read_json(failed / "progress.json") if failed else None
        device = "cpu"  # 以降は再実行の結果を確かめる
    result = read_json(job_dir / "result.json") if job_dir else None
    if result is None:
        problems.append("result.json が無い")
        if job_dir:
            progress = read_json(job_dir / "progress.json") or {}
            problems.append(f"progress: {progress.get('status')} {str(progress.get('message'))[:200]}")
    else:
        for key in ("mode", "resolution", "model_input", "device_used",
                    "vram_free_mb", "frame_count", "width", "height"):
            record[key] = result.get(key)
        written = (job_dir / "result.json").stat().st_mtime
        record["analysis_seconds"] = round(written - (job_dir / "job.json").stat().st_mtime, 1)
        spawned = job_dir / "worker_stderr.log"
        if spawned.exists():
            record["worker_seconds"] = round(written - spawned.stat().st_mtime, 1)
        record["png_count"] = sum(1 for _ in (job_dir / "depth").glob("depth_*.png"))
        if record["png_count"] != result["frame_count"]:
            problems.append(f"PNGが {record['png_count']}/{result['frame_count']} 枚")
        if result.get("mode") != mode:
            problems.append(f"mode が {result.get('mode')}")
        if result.get("device_used") != device:
            problems.append(f"装置が {result.get('device_used')}")
        if mode == "video":
            expected = resolution
            if resolution == "auto":
                free = result.get("vram_free_mb")
                expected = "high" if device == "gpu" and free and free >= HIGH_FREE_VRAM_MB else "standard"
            if result.get("resolution") != expected:
                problems.append(f"解像度が {result.get('resolution')}（想定 {expected}）")

    dumped = (read_json(settings / "selftest_objects.json") or {}).get("objects", [])
    folder = str(job_dir / "depth").replace("/", "\\").lower() if job_dir else None
    record["placed"] = any(
        o.get("layer") == OUTPUT_LAYER - 1
        and str(o.get("items", {}).get("保存フォルダー", "")).lower() == folder
        for o in dumped
    )
    if not record["placed"]:
        problems.append("深度マップの配置を確認できない")

    logs = sorted(set(log_dir.glob("*.log")) - before)
    errors = error_lines(logs)
    record["log_files"] = [p.name for p in logs]
    record["log_error_lines"] = len(errors)
    record["log_errors"] = errors[:10]
    if errors:
        problems.append(f"本体ログの ERROR が {len(errors)} 行")
    if record["leftover_processes"]:
        problems.append(f"プロセスが残った: {record['leftover_processes']}")
    if record["forced_kill"]:
        problems.append("本体を強制終了した")
    elif record["exit_code"] != 0:
        problems.append(f"本体の終了コードが {record['exit_code']}")
    record["problems"] = problems
    record["ok"] = not problems
    return record


def table(records: list[dict]) -> str:
    cell = lambda value: "-" if value in (None, "") else str(value)
    head = ["素材", "組み合わせ", "mode", "解像度", "入力", "device_used", "GPU失敗の案内",
            "空きVRAM[MB]", "枚数", "解析[秒]", "ワーカー[秒]", "配置", "ERROR行", "残プロセス", "判定"]
    rows = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    for r in records:
        shape = r.get("model_input")
        rows.append("| " + " | ".join([
            r["material"], r["combo"], cell(r.get("mode")), cell(r.get("resolution")),
            "x".join(map(str, shape)) if shape else "-", cell(r.get("device_used")),
            "あり" if r.get("gpu_failure_status") else "-", cell(r.get("vram_free_mb")),
            cell(r.get("png_count")), cell(r.get("analysis_seconds")), cell(r.get("worker_seconds")),
            "OK" if r.get("placed") else "NG", cell(r.get("log_error_lines")),
            str(len(r.get("leftover_processes", []))), "OK" if r["ok"] else "NG",
        ]) + " |")
    failures = [f"- {r['material']} / {r['combo']}: {' / '.join(r['problems'])}" for r in records if not r["ok"]]
    return "\n".join(rows + ([""] + failures if failures else [])) + "\n"


def selftest_aux2(args) -> Path:
    if args.selftest_aux2:
        return args.selftest_aux2
    target = ROOT / "target" / "selftest"
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", "depth-map-su",
                    "--features", "selftest", "--target-dir", str(target)], cwd=ROOT, check=True)
    return target / "release" / "depth_map_su.dll"


def main() -> int:
    # リダイレクト先でも日本語が読めるように UTF-8 で出力する。
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0],
                                     epilog="手順の詳細はファイル冒頭の説明を参照")
    parser.add_argument("--aviutl2", required=True, type=Path, help="検証用 AviUtl2 のフォルダー")
    parser.add_argument("--out", required=True, type=Path, help="出力先フォルダー")
    parser.add_argument("--image", type=Path, help="静止画の素材")
    parser.add_argument("--video", type=Path, help="動画の素材")
    parser.add_argument("--lwinput", type=Path, help="導入先に無いときにコピーする lwinput.aui2")
    parser.add_argument("--selftest-aux2", type=Path, help="ビルド済みの selftest 版 aux2（省略時はビルド）")
    parser.add_argument("--only", help="組み合わせ名をカンマ区切りで指定（video-gpu-high / video-cpu-high も指定可）")
    parser.add_argument("--image-frames", type=int, default=40, help="静止画オブジェクトの長さ（フレーム）")
    parser.add_argument("--video-frames", type=int,
                        help="動画オブジェクトの長さ（フレーム）。省略時は本体が決める長さで、素材の長さとは限らない")
    parser.add_argument("--timeout", type=int, default=900, help="1回の解析の上限（秒）")
    args = parser.parse_args()
    args.aviutl2, args.out = args.aviutl2.resolve(), args.out.resolve()

    materials = [(kind, path.resolve()) for kind, path in (("image", args.image), ("video", args.video)) if path]
    if not materials:
        parser.error("--image か --video を指定してください")
    for _, path in materials:
        if not path.is_file():
            parser.error(f"素材がありません: {path}")
    if not (args.aviutl2 / "aviutl2.exe").is_file() or not (args.aviutl2 / "data").is_dir():
        parser.error("--aviutl2 には aviutl2.exe と data フォルダーのある検証用フォルダーを指定してください")
    if alive(args.aviutl2):
        parser.error("指定フォルダーの AviUtl2（または推論ワーカー）が起動中です。終了してから実行してください")
    combos = COMBOS
    if args.only:
        names = {n.strip() for n in args.only.split(",")}
        combos = [c for c in COMBOS + EXTRA_COMBOS if c[0] in names]
        if len(combos) != len(names):
            parser.error("--only: " + ", ".join(c[0] for c in COMBOS + EXTRA_COMBOS))

    aux2 = selftest_aux2(args)
    if b"selftest_plan" not in aux2.read_bytes():
        parser.error(f"selftest 版の aux2 ではありません: {aux2}")
    subprocess.run([sys.executable, str(ROOT / "tools" / "simulate_catalog_install.py"), str(args.aviutl2)],
                   check=True, capture_output=True)
    if args.video and not any((args.aviutl2 / "data" / "Plugin").rglob("lwinput*.aui2")):
        if not args.lwinput or not args.lwinput.is_file():
            parser.error("導入先に lwinput.aui2 がありません。--lwinput で指定してください")
        shutil.copy2(args.lwinput, args.aviutl2 / "data" / "Plugin" / args.lwinput.name)

    args.out.mkdir(parents=True, exist_ok=True)
    installed = args.aviutl2 / PLUGIN / AUX2
    release = args.out / (AUX2 + ".release")
    shutil.copy2(installed, release)
    records = []
    try:
        shutil.copy2(aux2, installed)
        for material, media in materials:
            for combo in combos:
                print(f"== {material} / {combo[0]}", flush=True)
                record = run_case(args, combo, material, media)
                records.append(record)
                print("OK" if record["ok"] else "NG: " + " / ".join(record["problems"]), flush=True)
                # 途中で止まっても結果が残るよう、毎回書き直す。
                summary = {"cases": records, "ok": all(r["ok"] for r in records),
                           "total": len(records), "failed": sum(not r["ok"] for r in records)}
                (args.out / "summary.json").write_text(
                    json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
                (args.out / "summary.md").write_text(table(records), encoding="utf-8")
    finally:
        if not alive(args.aviutl2):
            shutil.copy2(release, installed)
            release.unlink()
        else:
            print(f"本体が起動中のため aux2 を戻せませんでした。配布版: {release}", flush=True)

    print()
    print(table(records))
    print(f"{len(records)}件中 NG {sum(not r['ok'] for r in records)}件: {args.out / 'summary.json'}")
    return 0 if all(r["ok"] for r in records) else 1


if __name__ == "__main__":
    sys.exit(main())
