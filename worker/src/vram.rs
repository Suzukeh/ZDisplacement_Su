//! 推論に使うGPUの空き専用メモリを調べる（動画用モードの解像度「自動」だけが使う）。
//!
//! DXGI の `QueryVideoMemoryInfo` は自プロセスの割り当て枠で、他のアプリの使用量を
//! 反映しないため使わない。DXGI のアダプター記述にある専用メモリの総量から、
//! 性能カウンター `GPU Adapter Memory\Dedicated Usage`（タスクマネージャーと同じ
//! システム全体の使用量）を引く。どれかが取得できなければ None（呼び出し側は標準解像度）。
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory1,
    IDXGIFactory6,
};
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::{Interface, PCWSTR};

/// 空き専用メモリ（バイト）。`device_id` は DirectML に指定するアダプター番号で、
/// None のときは DirectML と同じ高性能側のGPUを調べる。
pub fn free_dedicated_memory(device_id: Option<i32>) -> Option<u64> {
    // SAFETY: 取得した COM オブジェクトはこの関数内だけで使う。
    let description = unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter1 = match device_id {
            Some(id) => factory.EnumAdapters1(u32::try_from(id).ok()?).ok()?,
            None => factory
                .cast::<IDXGIFactory6>()
                .ok()?
                .EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
                .ok()?,
        };
        adapter.GetDesc1().ok()?
    };
    let total = description.DedicatedVideoMemory as u64;
    let path = format!(
        "\\GPU Adapter Memory(luid_0x{:08X}_0x{:08X}_phys_0)\\Dedicated Usage",
        description.AdapterLuid.HighPart, description.AdapterLuid.LowPart
    );
    Some(total.saturating_sub(counter_value(&path)?))
}

/// 性能カウンターの現在値を1回読む。
fn counter_value(path: &str) -> Option<u64> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut query = PDH_HQUERY::default();
    // SAFETY: wide は呼び出し中ずっと有効なNUL終端文字列。query は必ず閉じる。
    unsafe {
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
            return None;
        }
        let mut counter = PDH_HCOUNTER::default();
        let mut value = PDH_FMT_COUNTERVALUE::default();
        let ok = PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) == 0
            && PdhCollectQueryData(query) == 0
            && PdhGetFormattedCounterValue(counter, PDH_FMT_LARGE, None, &mut value) == 0
            && value.CStatus == 0;
        let result = ok.then_some(value.Anonymous.largeValue);
        PdhCloseQuery(query);
        result.and_then(|v| u64::try_from(v).ok())
    }
}
