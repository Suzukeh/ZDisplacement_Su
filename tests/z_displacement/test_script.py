"""導入済みLuaJITとAPI契約スタブによるZ変位の回帰テスト。"""
from pathlib import Path
import unittest

import lua_runtime as CHECK

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "Script" / "Z変位_Su.anm2"

STUB = """
obj = {w=320,h=180,ox=11,oy=12,oz=13,cx=2,cy=3,cz=4,
       zoom=0.8,sx=1.2,sy=0.9,rx=15,ry=35,rz=5,aspect=0.2,alpha=0.6}
local target = 'framebuffer'
local buffers = {object={320,180}}
local get_target = nil
local options = {culling=0,draw_state=false}
local alpha_source = __ALPHA__
local sample_count = 0
local image_w,image_h = 320,180
local framebuffer_calls = {}
local map_calls = 0
local map_transform_ok = false
local following_calls = 0
local external_loaded = false
local source_restored = false
local load_kind = nil
function obj.getpixeldata(target,format)
    assert(target=='object' and format=='rgba')
    return 'saved-rgba',320,180
end
function obj.putpixeldata(target,data,w,h,format)
    assert(target=='object' and data=='saved-rgba' and format=='rgba')
    obj.w,obj.h=w,h
    external_loaded=false
    source_restored=true
end
function obj.load(kind,...)
    load_kind=kind
    if kind=='image' or kind=='movie' or kind=='layer' then
        external_loaded=true
        obj.w,obj.h=64,32
        return true
    end
    return false
end

function obj.setoption(name,value,w,h)
    if name == 'drawtarget' then
        target=value
        if w then buffers.tempbuffer={w,h} end
    else options[name]=value end
end
function obj.getoption(name) return options[name] end
function obj.clearbuffer(name,w,h)
    if w then buffers[name]={w,h} end
end
function obj.copybuffer(dst,src)
    assert(buffers[src], 'missing buffer '..src)
    buffers[dst]={buffers[src][1],buffers[src][2]}
    if dst=='object' then obj.w,obj.h=unpack(buffers[dst]) end
end
function obj.pixeloption(name,value)
    assert(name=='get' and value=='object')
    get_target=value
end
function obj.getpixel(x,y,kind)
    assert(get_target=='object')
    -- AviUtl2 同梱の lua.txt: "rgb" returns four 8-bit channels.
    assert(kind=='rgb', 'getpixel type must be rgb')
    assert(x>=0 and y>=0 and x<obj.w and y<obj.h, 'sample out of range')
    sample_count=sample_count+1
    local lum = obj.w>1 and (x/(obj.w-1))*255 or 127.5
    return lum,lum,lum,alpha_source
end
function obj.effect(name,...)
    if name==nil then following_calls=following_calls+1; return end
    error('unexpected built-in effect '..name)
end
function obj.drawpoly(vertices,...)
    if target=='tempbuffer' then
        map_calls=map_calls+1
        local args={...}
        map_transform_ok=obj.rx==15 and obj.ry==35 and obj.zoom==0.8 and args[2]==1
    else
        options.draw_state=true
        framebuffer_calls[#framebuffer_calls+1]={vertices=vertices,args={...}}
    end
end
"""


def run_lua(assertions, *, alpha=255, params="", catch=False):
    source = SOURCE.read_text(encoding="utf-8")
    invoke = "local succeeded,reason=pcall(effect)" if catch else "effect()"
    script = (STUB.replace("__ALPHA__", str(alpha)) + CHECK.header_defaults(source)
              + params + "\nlocal function effect()\n" + source + "\nend\n" + invoke + "\n" + assertions)
    dll = CHECK.load_luajit()
    state = dll.luaL_newstate()
    dll.luaL_openlibs(state)
    try:
        status = dll.luaL_loadstring(state, script.encode("utf-8"))
        if status == 0:
            status = dll.lua_pcall(state, 0, 0, 0)
        if status:
            raise AssertionError(CHECK.pop_error(dll, state))
    finally:
        dll.lua_close(state)


class ScriptTests(unittest.TestCase):
    def test_continuous_surface_uses_two_triangles_per_cell(self):
        run_lua("""
assert(#framebuffer_calls==1)
local call=framebuffer_calls[1]
assert(call.args[1]==3, 'continuous surface must use triangles')
assert(#call.vertices==2*3*6, 'unexpected triangle vertex count')
for _,v in ipairs(call.vertices) do
    assert(#v==5, 'expected x,y,z,u,v')
    assert(v[4]>=0 and v[4]<=1 and v[5]>=0 and v[5]<=1, 'UV not normalized')
end
assert(math.abs(call.vertices[1][3]-50)<0.001, 'black endpoint height')
assert(math.abs(call.vertices[#call.vertices-1][3]+50)<0.001, 'white endpoint height')
""", params="div_x=2; div_y=3")

    def test_map_blur_preserves_size_and_softens_heights(self):
        run_lua("""
assert(obj.w==320 and obj.h==180, 'blur changed source size')
assert(#framebuffer_calls==1)
local first=framebuffer_calls[1].vertices[1]
assert(first[3]>0 and first[3]<50, 'blur did not soften black endpoint')
assert(obj.rx==15 and obj.ry==35 and obj.rz==5 and obj.alpha==0.6, 'object state changed')
""", params="div_x=2; div_y=2; blur=2")

    def test_height_map_does_not_depend_on_object_transform_or_opacity(self):
        run_lua("""
assert(sample_count==33*33)
assert(obj.rx==15 and obj.ry==35 and obj.zoom==0.8 and obj.alpha==0.6, 'sampling changed object state')
""")

    def test_following_effects_are_applied_before_mesh_generation(self):
        run_lua("assert(following_calls==1, 'following effects were dropped')")

    def test_culling_option_is_restored(self):
        run_lua("assert(options.culling==0, 'culling option leaked to later draws')")

    def test_sampling_error_restores_source_and_options(self):
        run_lua("""
assert(not succeeded and tostring(reason):find('sampling failure',1,true))
assert(obj.w==320 and obj.h==180, 'source buffer not restored after sampling error')
assert(target=='framebuffer' and options.culling==1, 'draw options leaked after sampling error')
""", params="options.culling=1; obj.getpixel=function() error('sampling failure') end", catch=True)

    def test_mesh_error_restores_culling(self):
        run_lua("""
assert(not succeeded and tostring(reason):find('mesh failure',1,true))
assert(options.culling==0, 'culling leaked after mesh error')
""", params="local draw=obj.drawpoly; obj.drawpoly=function(...) if target=='framebuffer' then error('mesh failure') end return draw(...) end", catch=True)

    def test_zero_strength_is_exact_bypass(self):
        run_lua("assert(map_calls==0 and #framebuffer_calls==0 and following_calls==0); "
                "assert(obj.w==320 and obj.h==180)", params="strength=0")

    def test_face_modes_and_grid_boundaries(self):
        for mode in (0, 1, 2):
            for grid in (1, 192):
                with self.subTest(mode=mode, grid=grid):
                    run_lua("""
assert(#framebuffer_calls>=1)
local call=framebuffer_calls[1]
local expected=div_x*div_y*(face_mode==0 and 6 or 1)
assert(#call.vertices==expected, 'incorrect face count')
for _,v in ipairs(call.vertices) do
    for _,value in ipairs(v) do
        assert(type(value)=='number' and value==value and math.abs(value)<1e12, 'invalid vertex')
    end
end
""", params=f"face_mode={mode}; div_x={grid}; div_y={grid}")

    def test_negative_strength_inverts_height(self):
        run_lua("assert(framebuffer_calls[1].vertices[1][3]==-50)", params="strength=-100")

    def test_disable_following_effects(self):
        run_lua("assert(following_calls==0)", params="apply_following=false")

    def test_fully_transparent_image_emits_no_faces(self):
        run_lua("assert(#framebuffer_calls==0, 'transparent image emitted faces'); "
                "assert(options.draw_state==true, 'transparent image auto-draw not suppressed')", alpha=0)

    def test_external_map_supplies_height_but_preserves_source_rgba(self):
        run_lua("""
assert(framebuffer_calls[1].vertices[1][3] > 0, 'external map height not sampled')
assert(obj.getpixeldata and obj.putpixeldata, 'source RGBA must be retained independently')
assert(source_restored and obj.w==320 and obj.h==180, 'source RGBA was not restored')
""", params="map_source=1")

    def test_external_map_file_and_movie_sources_load(self):
        for source, expected in ((2, 'image'), (3, 'movie')):
            with self.subTest(source=source):
                run_lua(f"""
assert(source_restored and obj.w==320 and obj.h==180)
assert(load_kind=='{expected}')
""", params=f"map_source={source}; map_file='maps/height.png'")

if __name__ == "__main__":
    unittest.main(verbosity=2)
