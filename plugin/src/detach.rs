//! ホストがプラグイン画面の入れ物を壊すときに、egui の窓を先に切り離す。

//!
//! 本体の終了では、`UninitializePlugin`（このプラグインの Drop）より先にホストの窓が壊れ、
//! 子である egui の窓も一緒に壊れる。別スレッドで描画を続けている egui は、壊れた窓に
//! `ClientToScreen` を呼んで panic した（winit `window.rs:178`、実機で10回中4回）。
//! 子より先に届く親の `WM_DESTROY` で窓を切り離し、Drop で egui スレッド自身に閉じさせる。
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

static CHILD: AtomicIsize = AtomicIsize::new(0);
static CONTAINER: AtomicIsize = AtomicIsize::new(0);
static ORIGINAL: AtomicIsize = AtomicIsize::new(0);
/// ホストが画面を壊し始めた。egui スレッドは以後、共有状態のロックを待たない。
static HOST_CLOSING: AtomicBool = AtomicBool::new(false);

type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetParent(hwnd: isize) -> isize;
    fn SetParent(child: isize, parent: isize) -> isize;
    fn ShowWindow(hwnd: isize, command: i32) -> i32;
    fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn CallWindowProcW(
        previous: isize,
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
}

const GWLP_WNDPROC: i32 = -4;
const GWL_STYLE: i32 = -16;
const SW_HIDE: i32 = 0;
const WM_DESTROY: u32 = 0x0002;
const WS_CHILD: isize = 0x4000_0000;
const WS_POPUP: isize = 0x8000_0000;

pub fn host_closing() -> bool {
    HOST_CLOSING.load(Ordering::SeqCst)
}

/// `child` の親（ホストの入れ物）を監視する。親が無ければ `false`。呼び出しは親のスレッドで行う。
pub fn install(child: isize) -> bool {
    uninstall();
    // SAFETY: 同じプロセス内の窓の親を調べ、その窓プロシージャを差し替える。元の値は保持して呼び継ぐ。
    unsafe {
        let container = GetParent(child);
        if container == 0 {
            return false;
        }
        CHILD.store(child, Ordering::SeqCst);
        ORIGINAL.store(GetWindowLongPtrW(container, GWLP_WNDPROC), Ordering::SeqCst);
        CONTAINER.store(container, Ordering::SeqCst);
        HOST_CLOSING.store(false, Ordering::SeqCst);
        SetWindowLongPtrW(container, GWLP_WNDPROC, watch as WndProc as usize as isize);
    }
    true
}

/// 監視を解除する。DLL が外れた後に差し替えたプロシージャが呼ばれないようにする。
pub fn uninstall() {
    let container = CONTAINER.swap(0, Ordering::SeqCst);
    if container != 0 {
        // SAFETY: 自分が差し替えた窓にだけ、元のプロシージャを戻す。
        unsafe {
            if GetWindowLongPtrW(container, GWLP_WNDPROC) == watch as WndProc as usize as isize {
                SetWindowLongPtrW(container, GWLP_WNDPROC, ORIGINAL.load(Ordering::SeqCst));
            }
        }
    }
}

unsafe extern "system" fn watch(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    let original = ORIGINAL.load(Ordering::SeqCst);
    // 画面が別の入れ物へ移されていた場合は、古い入れ物が壊れても何もしない。
    // SAFETY: 親を調べるだけ。
    if message == WM_DESTROY
        && CONTAINER.load(Ordering::SeqCst) == hwnd
        && unsafe { GetParent(CHILD.load(Ordering::SeqCst)) } == hwnd
    {
        // 先に印を付ける。SetParent は egui スレッドの応答を待つので、egui 側を止めない。
        HOST_CLOSING.store(true, Ordering::SeqCst);
        let child = CHILD.load(Ordering::SeqCst);
        uninstall();
        // SAFETY: 壊される直前の親から、自分の窓を外すだけ。
        unsafe {
            ShowWindow(child, SW_HIDE);
            SetParent(child, 0);
            let style = GetWindowLongPtrW(child, GWL_STYLE);
            SetWindowLongPtrW(child, GWL_STYLE, (style & !WS_CHILD) | WS_POPUP);
        }
    }
    // SAFETY: original は差し替え前の窓プロシージャ。
    unsafe { CallWindowProcW(original, hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: *const u8,
        ) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn IsWindow(hwnd: isize) -> i32;
        fn GetParent(hwnd: isize) -> isize;
        fn SetParent(child: isize, parent: isize) -> isize;
    }

    fn window(style: u32, parent: isize) -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: 組み込みの STATIC クラスで、テスト用の非表示の窓を作る。
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                style,
                0,
                0,
                10,
                10,
                parent,
                0,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(hwnd, 0);
        hwnd
    }

    const WS_CHILD: u32 = 0x4000_0000;
    const WS_POPUP: u32 = 0x8000_0000;

    // 監視の状態はプロセス内で1つなので、1つのテストで順に確認する。
    #[test]
    fn child_survives_destruction_of_the_host_container() {
        // 親が無い窓は監視できない。
        let lonely = window(WS_POPUP, 0);
        assert!(!install(lonely));

        let host = window(WS_POPUP, 0);
        let container = window(WS_CHILD, host);
        let child = window(WS_CHILD, container);
        assert!(install(child));
        // SAFETY: このテストで作った窓だけを操作する。
        unsafe {
            // 本体の終了と同じく、一番上の窓を壊す。
            DestroyWindow(host);
            assert_eq!(IsWindow(container), 0);
            assert_ne!(IsWindow(child), 0, "子の窓が一緒に壊された");
            assert_ne!(GetParent(child), container);
            DestroyWindow(child);
        }
        uninstall();

        // 本体が画面を別の入れ物へ移した後に古い入れ物を壊しても、切り離さない。
        let old = window(WS_POPUP, 0);
        let new = window(WS_POPUP, 0);
        let child = window(WS_CHILD, old);
        assert!(install(child));
        // SAFETY: このテストで作った窓だけを操作する。
        unsafe {
            SetParent(child, new);
            DestroyWindow(old);
            assert!(!host_closing(), "終了と誤認した");
            assert_eq!(GetParent(child), new, "移した先から切り離した");
            DestroyWindow(new);
        }
        uninstall();

        // 監視を解除した後は、親と一緒に壊れる（元の窓プロシージャに戻っている）。
        let container = window(WS_POPUP, 0);
        let child = window(WS_CHILD, container);
        assert!(install(child));
        uninstall();
        // SAFETY: このテストで作った窓だけを操作する。
        unsafe {
            DestroyWindow(container);
            assert_eq!(IsWindow(child), 0);
            DestroyWindow(lonely);
        }
    }
}
