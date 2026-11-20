"""AviUtl2同梱LuaJITを使う（外部Pythonパッケージは不要）。"""
import ctypes
import os
from pathlib import Path
import re


def load_luajit():
    # AviUtl2 本体のフォルダー（luaJIT.dll がある場所）を環境変数 AVIUTL2_DIR で指定する。
    directory = os.environ.get("AVIUTL2_DIR")
    if not directory:
        raise SystemExit("環境変数 AVIUTL2_DIR に AviUtl2 本体のフォルダーを指定してください")
    dll = ctypes.WinDLL(str(Path(directory) / "luaJIT.dll"))
    dll.luaL_newstate.restype = ctypes.c_void_p
    dll.luaL_openlibs.argtypes = [ctypes.c_void_p]
    dll.luaL_loadstring.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    dll.luaL_loadstring.restype = ctypes.c_int
    dll.lua_pcall.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int]
    dll.lua_pcall.restype = ctypes.c_int
    dll.lua_tolstring.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.POINTER(ctypes.c_size_t)]
    dll.lua_tolstring.restype = ctypes.c_char_p
    dll.lua_close.argtypes = [ctypes.c_void_p]
    return dll


def pop_error(dll, state):
    length = ctypes.c_size_t()
    raw = dll.lua_tolstring(state, -1, ctypes.byref(length))
    return raw.decode("utf-8", "replace") if raw else "unknown Lua error"


def header_defaults(source):
    lines = []
    for kind, name, declaration in re.findall(r"^--(track|check|select)@([^:]+):(.+)$", source, re.M):
        fields = declaration.strip().split(",")
        if kind == "track":
            value = fields[3]
        elif kind == "check":
            value = fields[1]
        else:
            value = fields[0].split("=", 1)[1]
        lines.append(f"{name}={value}")
    return "\n".join(lines) + "\n"
