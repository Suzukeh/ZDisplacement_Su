use crate::{
    job::{ProjectData, Settings},
    pending::Pending,
};
use aviutl2::{
    AnyResult,
    generic::{
        GenericPlugin, GenericPluginTable, GlobalEditHandle, HostAppHandle, ProjectFile,
        ProjectFileError,
    },
};
use aviutl2_eframe::egui;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub static EDIT: GlobalEditHandle = GlobalEditHandle::new();
pub static GENERATION: AtomicU64 = AtomicU64::new(0);
pub static DIRTY: AtomicU64 = AtomicU64::new(0);
pub static SHUTDOWN: AtomicBool = AtomicBool::new(false);
/// ホストへ出して callback がまだ返っていないレンダリング要求。
pub static RENDERS: Pending = Pending::new();
static DRIVER_EXITED: AtomicBool = AtomicBool::new(false);
static DATA: OnceLock<Mutex<ProjectData>> = OnceLock::new();
static COMMANDS: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
pub static LOAD_ERROR: Mutex<Option<String>> = Mutex::new(None);
const PROJECT_KEY: &str = "DepthMap_Su.v1";

pub enum Command {
    /// オブジェクトメニューで確定した対象。メニューを実行した時点で取得する。
    Capture(Box<Result<crate::host::Target, String>>),
    Analyze,
    Cancel,
    Place,
    Check,
}
pub fn data() -> &'static Mutex<ProjectData> {
    DATA.get_or_init(|| Mutex::new(ProjectData::default()))
}
pub fn take_commands() -> Vec<Command> {
    COMMANDS
        .lock()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default()
}
fn enqueue(command: Command) {
    if let Ok(mut q) = COMMANDS.lock() {
        q.push_back(command);
    }
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

#[aviutl2::plugin(GenericPlugin)]
pub struct DepthMapPlugin {
    window: Option<aviutl2_eframe::EframeWindow>,
    app: Arc<Mutex<crate::gui::DepthApp>>,
    driver: Option<std::thread::JoinHandle<()>>,
    preserve_project_data: bool,
    // 検証ビルドの自動操作だけが参照する。配布ビルドでは未使用になる。
    #[cfg_attr(not(feature = "selftest"), allow(dead_code))]
    directory: PathBuf,
}

impl GenericPlugin for DepthMapPlugin {
    fn new(_info: aviutl2::AviUtl2Info) -> AnyResult<Self> {
        let _ = aviutl2::tracing_subscriber::fmt()
            .with_max_level(aviutl2::tracing::Level::INFO)
            .event_format(aviutl2::logger::AviUtl2Formatter)
            .with_writer(aviutl2::logger::AviUtl2LogWriter)
            .try_init();
        SHUTDOWN.store(false, Ordering::SeqCst);
        DRIVER_EXITED.store(false, Ordering::SeqCst);
        // 設定はユーザー別の書き込み可能領域へ。検証では DEPTHMAP_SETTINGS_DIR で差し替える。
        // ホストのデータフォルダ取得APIは効果呼び出し時に初期化されるため、ここでは使わない。
        let directory: PathBuf = std::env::var_os("DEPTHMAP_SETTINGS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir)
                    .join("DepthMap_Su")
            });
        let settings = std::fs::read_to_string(directory.join("settings.json"))
            .or_else(|_| std::fs::read_to_string(directory.join("runtime_settings.json")))
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default();
        // ワーカー未設定、または旧版（Pythonワーカー）の設定なら、同梱のexeを使う。
        let mut settings = settings;
        let outdated = settings.worker.as_os_str().is_empty()
            || settings
                .worker
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("py"));
        if let Some(folder) = module_folder() {
            if outdated {
                settings.worker = folder.join(crate::job::WORKER_FILE);
            }
            // 指定のモデルが無ければ、配布物に同梱したモデル（models/）を使う。
            let bundled = folder.join("models").join(crate::job::DEFAULT_MODEL_FILE);
            if !settings.model.is_file() && bundled.is_file() {
                settings.model = bundled;
            }
            let video = folder.join("models").join(crate::job::VIDEO_MODEL_FILE);
            if !settings.video_model.is_file() && video.is_file() {
                settings.video_model = video;
            }
        }
        let app = Arc::new(Mutex::new(crate::gui::DepthApp::new(
            directory.clone(),
            settings,
        )));
        let window_app = app.clone();
        let window = aviutl2_eframe::EframeWindow::new("深度マップ_Su", move |cc, handle| {
            let _ = CONTEXT.set(cc.egui_ctx.clone());
            Ok(Box::new(crate::gui::DepthView::new(cc, handle, window_app)))
        })?;
        Ok(Self {
            window: Some(window),
            app,
            driver: None,
            preserve_project_data: false,
            directory,
        })
    }
    fn plugin_info(&self) -> GenericPluginTable {
        GenericPluginTable {
            name: "深度マップ_Su".into(),
            information: format!("深度マップ_Su v{}", env!("CARGO_PKG_VERSION")),
        }
    }
    fn register(&mut self, registry: &mut HostAppHandle) {
        EDIT.init(registry.create_edit_handle());
        // ジョブ駆動スレッド。UI描画に依存させず、ドック非表示やメニュー操作だけでも解析を進める。
        let app = self.app.clone();
        self.driver = Some(std::thread::spawn(move || {
            while !SHUTDOWN.load(Ordering::SeqCst) {
                if let Ok(mut app) = app.lock() {
                    // 本体が画面を壊し始めたら解析をやめる。Drop まで待つと、他のプラグインが
                    // 先に終了処理で時間を使う構成では、ワーカーの完了まで本体が残った。
                    if crate::detach::host_closing() {
                        app.shutdown();
                    } else {
                        app.tick();
                    }
                }
                if let Some(ctx) = CONTEXT.get() {
                    ctx.request_repaint();
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            DRIVER_EXITED.store(true, Ordering::SeqCst);
        }));
        #[cfg(feature = "selftest")]
        crate::selftest::spawn(self.directory.clone(), self.app.clone());
        if let Some(window) = &self.window {
            match window.handle() {
                Ok(handle) => {
                    if let Err(e) = registry.register_window_client("深度マップ_Su", &handle) {
                        aviutl2::tracing::error!("画面の登録に失敗: {e}");
                    } else if !watch_host_window(&handle) {
                        aviutl2::tracing::warn!("画面の入れ物を監視できません");
                    }
                }
                Err(e) => aviutl2::tracing::error!("画面の初期化に失敗: {e}"),
            }
        }
        // 右クリックしたオブジェクトは、メニュー実行中だけ「選択」に入る。駆動スレッドで
        // 後から読むと消えていて、別のオブジェクト（設定画面の対象）を取ってしまう。
        // 駆動スレッドがメインスレッド待ちのことがあるため、ここでは app をロックしない。
        registry.register_object_menu("深度マップ_Su\\解析対象にする", || {
            let target = crate::host::selected(true).map_err(|e| format!("{e:#}"));
            enqueue(Command::Capture(Box::new(target)))
        });
        registry.register_edit_menu("深度マップ_Su\\選択を解析", || {
            enqueue(Command::Analyze)
        });
        registry.register_edit_menu("深度マップ_Su\\解析を中止", || {
            enqueue(Command::Cancel)
        });
        registry.register_edit_menu("深度マップ_Su\\最後のマップを配置", || {
            enqueue(Command::Place)
        });
        registry.register_edit_menu("深度マップ_Su\\再解析の必要性を確認", || {
            enqueue(Command::Check)
        });
    }
    fn on_project_load(&mut self, project: &mut ProjectFile) {
        GENERATION.fetch_add(1, Ordering::SeqCst);
        self.preserve_project_data = false;
        let loaded = match project.get_param_string(PROJECT_KEY) {
            Ok(text) => ProjectData::parse(&text),
            Err(ProjectFileError::RetrievalFailed(_)) => Ok(ProjectData::default()),
            Err(e) => Err(e.into()),
        };
        match loaded {
            Ok(value) => {
                if let Ok(mut state) = data().lock() {
                    *state = value;
                }
                if let Ok(mut error) = LOAD_ERROR.lock() {
                    *error = None;
                }
            }
            Err(error) => {
                self.preserve_project_data = true;
                if let Ok(mut state) = data().lock() {
                    *state = ProjectData::default();
                }
                if let Ok(mut state) = LOAD_ERROR.lock() {
                    *state = Some(format!(
                        "保存データを読めません。元データは上書きしません: {error:#}"
                    ));
                }
            }
        }
        if let Some(ctx) = CONTEXT.get() {
            ctx.request_repaint();
        }
    }
    fn on_project_save(&mut self, project: &mut ProjectFile) {
        if self.preserve_project_data {
            return;
        }
        let text = data()
            .lock()
            .ok()
            .and_then(|state| serde_json::to_string(&*state).ok());
        if let Some(text) = text
            && let Err(e) = project.set_param_string(PROJECT_KEY, &text)
        {
            aviutl2::tracing::error!("解析記録の保存に失敗: {e}");
        }
    }
    fn event_update_object_info(&mut self) {
        DIRTY.fetch_add(1, Ordering::SeqCst);
    }
}

impl Drop for DepthMapPlugin {
    fn drop(&mut self) {
        // 先にUIスレッドを止め、ホストへの新しいリクエストを禁止する。
        SHUTDOWN.store(true, Ordering::SeqCst);
        // 駆動スレッドの終了を待つ。メインスレッド上で無期限にjoinすると、
        // 駆動側が call_edit_section でメインスレッド待ちの場合に相互待ちになるため上限を設ける。
        if let Some(driver) = self.driver.take() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !DRIVER_EXITED.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if DRIVER_EXITED.load(Ordering::SeqCst) {
                let _ = driver.join();
            }
        }
        // 駆動スレッドが止まらなかった場合はロックを持ったままなので、待たない。
        let app = if DRIVER_EXITED.load(Ordering::SeqCst) {
            self.app.lock().ok()
        } else {
            self.app.try_lock().ok()
        };
        if let Some(mut app) = app {
            app.shutdown();
        }
        crate::detach::uninstall();
        drop(self.window.take());
        // callbackがDLLのアンロード後に呼ばれないよう、自分の未完了の要求だけを上限付きで待つ。
        // ホストの wait_rendering_task は終了処理中に呼ぶと戻らず、本体のプロセスが残った。
        if !RENDERS.wait_idle(std::time::Duration::from_secs(3)) {
            aviutl2::tracing::warn!("未完了のレンダリング要求を残して終了します");
        }
    }
}
aviutl2::register_generic_plugin!(DepthMapPlugin);

/// 登録でホストの入れ物に入った画面を監視し、本体の終了時の panic を防ぐ（`detach`）。
fn watch_host_window(handle: &aviutl2_eframe::EframeWindowHandle) -> bool {
    use aviutl2::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(window)) => crate::detach::install(window.hwnd.get()),
        _ => false,
    }
}

/// このプラグイン（.aux2）が置かれたフォルダー。同梱の推論ワーカーを探すのに使う。
fn module_folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleExW(
            flags: u32,
            name: *const u16,
            module: *mut *mut std::ffi::c_void,
        ) -> i32;
        fn GetModuleFileNameW(module: *mut std::ffi::c_void, buffer: *mut u16, size: u32) -> u32;
    }
    // GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT
    const FLAGS: u32 = 0x4 | 0x2;
    let mut module = std::ptr::null_mut();
    let address = module_folder as *const () as *const u16;
    // SAFETY: 自DLL内の関数アドレスからモジュールハンドルを得るだけで、参照カウントは変えない。
    if unsafe { GetModuleHandleExW(FLAGS, address, &mut module) } == 0 {
        return None;
    }
    let mut buffer = vec![0u16; 32768];
    // SAFETY: buffer は size 分確保済み。戻り値は書き込んだ文字数。
    let length = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
    if length == 0 {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]));
    path.parent().map(PathBuf::from)
}
