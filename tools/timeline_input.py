"""検証用AviUtl2のタイムライン操作（複数選択など）を自動化する（Windows専用）。

複数選択を設定する手段は本体SDKにもAviUtl2-MCPにも無いため、指定した検証用本体の
ウィンドウへマウス・キーのメッセージを送る。画面への入力ではないので、画面ロック中や
別の作業中でも動き、マウスカーソルは動かない。右クリックメニューは画面に表示される。

  python timeline_input.py --aviutl2 <検証用本体のフォルダー> click:370,695 ctrl+click:370,723 count

座標は主ウィンドウのクライアント座標。click の後の count に出る focus_layer で
どのレイヤーに当たったかを確かめられる。操作は左から順に実行する:

  click:x,y / dblclick:x,y    左クリック。先頭に ctrl+ shift+ を重ねられる
  drag:x1,y1,x2,y2            左ドラッグ。ctrl+drag は矩形内を複数選択
  rclick:x,y                  右クリック（メニューが開く）
  menu:項目/項目/項目         開いたメニューを項目名の一部で辿って実行
  esc                         開いたメニューを閉じる
  press:題名:x,y              題名を含むウィンドウ内（プラグインの設定画面など）をクリック
  count                       get_selection の選択レイヤーとフォーカスレイヤーを表示
  sleep:秒

確認済みの本体の動き（AviUtl2 2.1.20、このメッセージ送信による）:
  * 通常クリックはフォーカスだけで、get_selected_objects には入らない。
  * Ctrl+クリック1回は1件（フォーカス中のオブジェクトは含まれない）。2件以上にするには
    Ctrl+クリックを2回、または ctrl+drag を使う。
  * 修飾キーは MK_CONTROL ではなくキー状態で判定される（本スクリプトはキー状態を設定する）。
  * rclick は選択を右クリックした1件に置き換える。複数選択を保つには ctrl+rclick。
  * キーボードフォーカスが別の最上位ウィンドウ（浮動表示のプラグイン画面など）へ移ると
    選択は解除される。主ウィンドウ内（ドッキングした画面を含む）への移動では解除されない。
    そのため press 前の複数選択が残るのは、画面をドッキングしている場合だけ。

画面を実際に操作した場合（実入力）との一致は確認していない。
閉じる時は題名 "AviUtl" を含むウィンドウへ WM_CLOSE を送る（Process.CloseMainWindow は別の窓に
届くことがある）。編集済みなら保存確認が出る。
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes
import ctypes.wintypes as wt
import json
import queue
import subprocess
import sys
import threading
import time
from pathlib import Path

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32")
ENUM = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
MODIFIERS = {"ctrl": (0x0008, (0x11, 0xA2)), "shift": (0x0004, (0x10, 0xA0))}  # MK_*, VK_*
MOUSEMOVE, LDOWN, LUP, LDBLCLK, RDOWN, RUP = 0x200, 0x201, 0x202, 0x203, 0x204, 0x205
KEYDOWN, MN_GETHMENU, BY_POSITION, HILITE = 0x100, 0x01E1, 0x400, 0x80


def declare() -> None:
    user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    signatures = [
        (user32.PostMessageW, wt.BOOL, [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]),
        (user32.SendMessageW, ctypes.c_void_p, [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]),
        (user32.EnumWindows, wt.BOOL, [ENUM, wt.LPARAM]),
        (user32.EnumChildWindows, wt.BOOL, [wt.HWND, ENUM, wt.LPARAM]),
        (user32.EnumThreadWindows, wt.BOOL, [wt.DWORD, ENUM, wt.LPARAM]),
        (user32.GetMenuItemCount, ctypes.c_int, [wt.HMENU]),
        (user32.GetMenuStringW, ctypes.c_int,
         [wt.HMENU, wt.UINT, wt.LPWSTR, ctypes.c_int, wt.UINT]),
        (user32.GetMenuState, wt.UINT, [wt.HMENU, wt.UINT, wt.UINT]),
        (user32.GetSubMenu, wt.HMENU, [wt.HMENU, ctypes.c_int]),
        (kernel32.OpenProcess, wt.HANDLE, [wt.DWORD, wt.BOOL, wt.DWORD]),
        (kernel32.CloseHandle, wt.BOOL, [wt.HANDLE]),
        (kernel32.QueryFullProcessImageNameW, wt.BOOL,
         [wt.HANDLE, wt.DWORD, wt.LPWSTR, ctypes.POINTER(wt.DWORD)]),
    ]
    for function, result, arguments in signatures:
        function.restype, function.argtypes = result, arguments


def exe_of(hwnd) -> str:
    pid = wt.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    handle = kernel32.OpenProcess(0x1000, False, pid.value)
    if not handle:
        return ""
    buffer, size = ctypes.create_unicode_buffer(1024), wt.DWORD(1024)
    kernel32.QueryFullProcessImageNameW(handle, 0, buffer, ctypes.byref(size))
    kernel32.CloseHandle(handle)
    return buffer.value


def title_of(hwnd) -> str:
    buffer = ctypes.create_unicode_buffer(512)
    user32.GetWindowTextW(hwnd, buffer, 512)
    return buffer.value


def collect(enumerate_function, *leading) -> list[int]:
    found: list[int] = []
    enumerate_function(*leading, ENUM(lambda hwnd, _: found.append(hwnd) or True), 0)
    return found


class App:
    def __init__(self, folder: Path):
        exe = str(folder.resolve() / "aviutl2.exe").lower()
        # 指定フォルダーの本体以外へは何も送らない。
        self.windows = [hwnd for hwnd in collect(user32.EnumWindows)
                        if user32.IsWindowVisible(hwnd) and exe_of(hwnd).lower() == exe]
        mains = [hwnd for hwnd in self.windows if "AviUtl" in title_of(hwnd)]
        if not mains:
            raise SystemExit(f"主ウィンドウがありません: {exe}")
        self.main = mains[0]
        self.thread = user32.GetWindowThreadProcessId(self.main, None)

    def post(self, hwnd, message: int, wparam: int, x: int = 0, y: int = 0,
             pause: float = 0.15) -> None:
        user32.PostMessageW(hwnd, message, wparam, (y << 16) | (x & 0xFFFF))
        time.sleep(pause)

    @contextlib.contextmanager
    def keys(self, modifiers: list[str]):
        """本体の入力スレッドに接続し、修飾キーが押された状態を作る。yield は MK_* の値。"""
        message = wt.MSG()
        user32.PeekMessageW(ctypes.byref(message), None, 0, 0, 0)  # 自スレッドのキューを作る
        me = kernel32.GetCurrentThreadId()
        if not user32.AttachThreadInput(me, self.thread, True):
            raise SystemExit("中断: 入力スレッドに接続できません")
        old = (ctypes.c_ubyte * 256)()
        user32.GetKeyboardState(old)
        new = (ctypes.c_ubyte * 256)(*old)
        flags = 0
        for name in modifiers:
            flag, codes = MODIFIERS[name]
            flags |= flag
            for code in codes:
                new[code] = 0x80
        user32.SetKeyboardState(new)
        try:
            yield flags
            time.sleep(0.4)  # 本体が処理し終えるまで押したままにする
        finally:
            user32.SetKeyboardState(old)
            user32.AttachThreadInput(me, self.thread, False)
            # 次の操作がダブルクリックと解釈されないように間を空ける。
            time.sleep(user32.GetDoubleClickTime() / 1000 + 0.1)

    def click(self, modifiers, x, y) -> None:
        with self.keys(modifiers) as mk:
            self.post(self.main, MOUSEMOVE, mk, x, y)
            self.post(self.main, LDOWN, mk | 1, x, y)
            self.post(self.main, LUP, mk, x, y)

    def dblclick(self, modifiers, x, y) -> None:
        with self.keys(modifiers) as mk:
            self.post(self.main, MOUSEMOVE, mk, x, y)
            self.post(self.main, LDOWN, mk | 1, x, y)
            self.post(self.main, LUP, mk, x, y, 0.05)
            self.post(self.main, LDBLCLK, mk | 1, x, y, 0.05)
            self.post(self.main, LUP, mk, x, y)

    def drag(self, modifiers, x1, y1, x2, y2) -> None:
        with self.keys(modifiers) as mk:
            self.post(self.main, MOUSEMOVE, mk, x1, y1)
            self.post(self.main, LDOWN, mk | 1, x1, y1)
            for step in range(1, 11):
                self.post(self.main, MOUSEMOVE, mk | 1,
                          x1 + (x2 - x1) * step // 10, y1 + (y2 - y1) * step // 10, 0.05)
            self.post(self.main, LUP, mk, x2, y2)

    def rclick(self, modifiers, x, y) -> None:
        with self.keys(modifiers) as mk:
            self.post(self.main, MOUSEMOVE, mk, x, y)
            self.post(self.main, RDOWN, mk | 2, x, y)
            self.post(self.main, RUP, mk, x, y, 0.8)
        if not self.menus():
            raise SystemExit("中断: メニューが開きません")

    # ---- メニュー ----
    def menus(self) -> list[int]:
        found = []
        for hwnd in collect(user32.EnumThreadWindows, self.thread):
            name = ctypes.create_unicode_buffer(64)
            user32.GetClassNameW(hwnd, name, 64)
            if name.value == "#32768" and user32.IsWindowVisible(hwnd):
                found.append(user32.SendMessageW(hwnd, MN_GETHMENU, 0, 0))
        return found

    def key(self, vk: int) -> None:
        # メニュー表示中のメッセージループが、持ち主宛てのキーを処理する。
        self.post(self.main, KEYDOWN, vk, pause=0.12)

    def close_menus(self) -> None:
        for _ in range(5):
            if self.menus():
                self.key(0x1B)

    def menu(self, path: str) -> None:
        if not self.menus():
            raise SystemExit("中断: メニューが開いていません（先に rclick）")
        menu = self.menus()[0]
        labels = path.split("/")
        for depth, label in enumerate(labels):
            count = user32.GetMenuItemCount(menu)
            texts = []
            for index in range(count):
                buffer = ctypes.create_unicode_buffer(256)
                user32.GetMenuStringW(menu, index, buffer, 256, BY_POSITION)
                texts.append(buffer.value)
            index = next((i for i, text in enumerate(texts) if label in text), None)
            for _ in range(count + 2):
                if index is None or user32.GetMenuState(menu, index, BY_POSITION) & HILITE:
                    break
                self.key(0x28)  # ↓
            if index is None or not user32.GetMenuState(menu, index, BY_POSITION) & HILITE:
                self.close_menus()
                raise SystemExit(f"中断: メニュー項目がありません: {label} / {texts}")
            if depth + 1 < len(labels):
                self.key(0x27)  # → サブメニューを開く
                time.sleep(0.5)
                menu = user32.GetSubMenu(menu, index)
            else:
                self.key(0x0D)
                time.sleep(1.5)

    # ---- プラグインの画面 ----
    def press(self, title: str, x: int, y: int) -> None:
        every = [*self.windows]
        for hwnd in self.windows:
            every += collect(user32.EnumChildWindows, hwnd)
        frame = next((hwnd for hwnd in every if title in title_of(hwnd)
                      and hwnd != self.main), None)
        if frame is None:
            raise SystemExit(f"中断: ウィンドウがありません: {title}")
        children = collect(user32.EnumChildWindows, frame)
        target = children[-1] if children else frame
        # winit(egui) は座標が前回と同じだと移動を通知せず、クリックも無視されるため、
        # 一度ずらしてから戻す。直後の WM_MOUSELEAVE を避けるため間を空けずに送る。
        self.post(target, MOUSEMOVE, 0, x + 3, y + 1, 0)
        self.post(target, MOUSEMOVE, 0, x, y, 0)
        self.post(target, LDOWN, 1, x, y, 0)
        self.post(target, LUP, 0, x, y, 0.8)


def selection(folder: Path) -> dict:
    """AviUtl2-MCP で選択中とフォーカス中のレイヤー（0始まり）を読む。"""
    exe = folder / "data/Plugin/AviUtl2-MCP/aviutl2-mcp.exe"
    process = subprocess.Popen([str(exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, encoding="utf-8", bufsize=1)
    lines: queue.Queue = queue.Queue()
    threading.Thread(target=lambda: [lines.put(line) for line in process.stdout], daemon=True).start()
    serial = 0

    def post(message: dict) -> None:
        process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        process.stdin.flush()

    def request(method: str, params: dict) -> dict:
        nonlocal serial
        serial += 1
        post({"id": serial, "method": method, "params": params})
        while True:
            message = json.loads(lines.get(timeout=30))
            if message.get("id") == serial:
                if "error" in message:
                    raise RuntimeError(message["error"])
                return message["result"]

    def call(name: str, arguments: dict) -> dict:
        result = request("tools/call", {"name": name, "arguments": arguments})
        text = "".join(part.get("text", "") for part in result["content"])
        if result.get("isError"):
            raise RuntimeError(text)
        return json.loads(text)

    def layer(value):
        if isinstance(value, dict):
            if "layer" in value and "start" in value:
                return value["layer"]
            value = list(value.values())
        if isinstance(value, list):
            return next((found for found in map(layer, value) if found is not None), None)
        return None

    try:
        request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                               "clientInfo": {"name": "timeline-input", "version": "1"}})
        post({"method": "notifications/initialized"})
        state = call("get_selection", {})["selection"]
        focus = None
        if "focus_object_id" in state:
            focus = layer(call("inspect_object", {"object_id": state["focus_object_id"]}))
        return {"selected": len(state["objects"]),
                "layers": [item["layer"] for item in state["objects"]], "focus_layer": focus}
    finally:
        process.terminate()
        process.wait(timeout=10)


POINTS = {"click": 2, "dblclick": 2, "drag": 4, "rclick": 2}


def parse(operation: str) -> tuple[str, list[str], str]:
    head, _, argument = operation.partition(":")
    *modifiers, action = head.split("+")
    if action not in (*POINTS, "menu", "esc", "press", "count", "sleep") or any(
            name not in MODIFIERS for name in modifiers):
        raise SystemExit(f"不明な操作: {operation}")
    if action in POINTS and len(argument.split(",")) != POINTS[action]:
        raise SystemExit(f"座標の数が違います: {operation}")
    return action, modifiers, argument


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--aviutl2", required=True, type=Path, help="検証用本体のフォルダー")
    parser.add_argument("operations", nargs="+")
    args = parser.parse_args()
    operations = [parse(operation) for operation in args.operations]  # 送る前に全部確かめる
    declare()
    app = App(args.aviutl2)
    for action, modifiers, argument in operations:
        if action in POINTS:
            getattr(app, action)(modifiers, *map(int, argument.split(",")))
        elif action == "menu":
            app.menu(argument)
        elif action == "esc":
            app.close_menus()
        elif action == "press":
            title, _, point = argument.rpartition(":")
            app.press(title, *map(int, point.split(",")))
        elif action == "sleep":
            time.sleep(float(argument))
        if action == "count":
            print(json.dumps(selection(args.aviutl2), ensure_ascii=False))
        else:
            print("+".join([*modifiers, action]), argument)


if __name__ == "__main__":
    main()
