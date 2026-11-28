//! 解析ジョブのUI。保存済みマップの再生にはこのUIも推論器も関与しない。
use crate::{
    host::{self, Target},
    job::{
        Device, JobSpec, Mode, SavedMap, Settings, VideoResolution, WorkerResult,
        gpu_failure_guide, packed_rgba,
    },
    plugin::{self, Command, DIRTY, EDIT, GENERATION, SHUTDOWN},
};
use anyhow::{Context, Result, bail, ensure};
use aviutl2_eframe::{AviUtl2EframeHandle, eframe, egui};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static JOB_SERIAL: AtomicU64 = AtomicU64::new(0);
struct ImageFrame {
    width: u32,
    height: u32,
    bytes: Vec<u8>,
}
struct ActiveJob {
    target: Target,
    spec: JobSpec,
    directory: PathBuf,
    captured: usize,
    waiting_since: Option<Instant>,
    sender: mpsc::Sender<Result<ImageFrame, String>>,
    receiver: mpsc::Receiver<Result<ImageFrame, String>>,
    process: Option<Child>,
    cancelled: bool,
}
impl Drop for ActiveJob {
    fn drop(&mut self) {
        if let Some(child) = &mut self.process {
            // 自分で起動した子だけを終了し、アンロード後の孤児プロセスを残さない。
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

pub struct DepthApp {
    directory: PathBuf,
    pub settings: Settings,
    target: Option<Target>,
    active: Option<ActiveJob>,
    pub status: String,
    stale: bool,
    generation: u64,
    dirty: u64,
    auto_place: bool,
    last_diagnostic: String,
    /// GPUで失敗した解析の対象。あれば「CPUで再実行」を表示する。
    gpu_retry: Option<Target>,
}

impl DepthApp {
    /// 本番用の状態。ジョブは `plugin` の駆動スレッドが `tick` で進め、UIは表示だけを行う。
    pub fn new(directory: PathBuf, settings: Settings) -> Self {
        Self {
            directory,
            settings,
            target: None,
            active: None,
            status: "写真・動画のオブジェクトを選択してください".into(),
            stale: false,
            generation: GENERATION.load(Ordering::SeqCst),
            dirty: DIRTY.load(Ordering::SeqCst),
            auto_place: true,
            last_diagnostic: String::new(),
            gpu_retry: None,
        }
    }
    /// 1周期ぶんのジョブ処理を進める。駆動スレッドから呼ぶ。
    /// ホストAPIは call_edit_section 経由でメインスレッドに渡るため、呼び出し元スレッドは問わない。
    pub fn tick(&mut self) {
        if !SHUTDOWN.load(Ordering::SeqCst) && EDIT.is_ready() {
            self.update_jobs();
        }
    }
    /// 終了時: 自分で起動した推論ワーカーを止める。
    pub fn shutdown(&mut self) {
        self.cancel();
        self.active = None;
    }
    pub fn headless() -> Self {
        Self {
            directory: PathBuf::new(),
            settings: Settings::default(),
            target: None,
            active: None,
            status: "再解析が必要です".into(),
            stale: true,
            generation: 0,
            dirty: 0,
            auto_place: false,
            last_diagnostic: String::new(),
            gpu_retry: None,
        }
    }
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }
    /// 検証用: 状態の要約（記録数・再解析フラグ・表示中の文言）。
    #[cfg(feature = "selftest")]
    pub fn summary(&self) -> String {
        let count = plugin::data().lock().map(|d| d.maps.len()).unwrap_or(0);
        format!("maps={count} stale={} status={}", self.stale, self.status)
    }
    #[cfg(feature = "selftest")]
    pub fn status_text(&self) -> &str {
        &self.status
    }
    pub fn output_layer(&self) -> usize {
        self.settings.output_layer
    }
    /// 検証ビルドの自動操作から1手だけ実行する。
    pub fn run_step(&mut self, step: &str) -> Result<String> {
        if let Some(rest) = step.strip_prefix("target_at:") {
            let (layer, frame) = rest
                .split_once(',')
                .context("target_at:レイヤー,フレーム")?;
            let target = host::target_at(
                layer.trim().parse()?,
                frame.trim().parse()?,
                self.settings.apply_effects,
            )?;
            self.status = format!("対象: {}", target.source.name);
            self.target = Some(target);
            return Ok("target captured".into());
        }
        match step {
            "capture" => self.capture().map(|()| "target captured".to_string()),
            "start" => self.start().map(|()| "job started".to_string()),
            "retry_cpu" => self
                .retry_on_cpu()
                .map(|()| "job restarted on cpu".to_string()),
            "cancel" => {
                self.cancel();
                Ok("cancel requested".to_string())
            }
            "place" => self.place().map(|()| "map placed".to_string()),
            "check" => self.check().map(|()| format!("stale={}", self.stale)),
            other => bail!("unknown step: {other}"),
        }
    }
    #[cfg(feature = "selftest")]
    pub fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }
    pub fn has_object(&self, layer: usize, frame: usize) -> bool {
        host::has_object(layer, frame)
    }
    fn capture(&mut self) -> Result<()> {
        ensure!(self.active.is_none(), "解析中は対象を変更できません");
        let target = host::selected(self.settings.apply_effects)?;
        self.accept(target);
        Ok(())
    }
    /// 取得済みの対象を解析対象にする。
    fn accept(&mut self, mut target: Target) {
        target.source.apply_effects = self.settings.apply_effects;
        self.status = format!(
            "対象: {} / {}フレーム",
            target.source.name,
            target.source.end - target.source.start + 1
        );
        self.target = Some(target);
        self.gpu_retry = None;
    }
    fn start(&mut self) -> Result<()> {
        ensure!(self.active.is_none(), "すでに解析中です");
        self.settings.validate()?;
        if self.target.is_none() {
            self.capture()?;
        }
        let mut target = self.target.clone().context("解析対象がありません")?;
        target.source.apply_effects = self.settings.apply_effects;
        host::validate_target(&target)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let serial = JOB_SERIAL.fetch_add(1, Ordering::Relaxed);
        let directory = self
            .settings
            .cache_root
            .join(format!("map-{stamp}-{serial}"));
        fs::create_dir_all(directory.join("input"))?;
        let model = self.settings.selected_model().to_path_buf();
        let mut spec = JobSpec::new(&target.source, &directory, model)?;
        spec.device = self.settings.device;
        spec.mode = self.settings.mode;
        spec.video_resolution = self.settings.video_resolution;
        fs::write(
            directory.join("job.json"),
            serde_json::to_vec_pretty(&spec)?,
        )?;
        let (sender, receiver) = mpsc::channel();
        self.active = Some(ActiveJob {
            target,
            spec,
            directory,
            captured: 0,
            waiting_since: None,
            sender,
            receiver,
            process: None,
            cancelled: false,
        });
        self.gpu_retry = None;
        self.status = "解析元のフレームを取得中".into();
        self.stale = false;
        self.save_settings()?;
        Ok(())
    }
    /// GPUで失敗した対象を、装置の設定を CPU にして解析し直す。
    fn retry_on_cpu(&mut self) -> Result<()> {
        ensure!(self.active.is_none(), "すでに解析中です");
        let target = self
            .gpu_retry
            .clone()
            .context("再実行する解析がありません")?;
        self.settings.device = Device::Cpu;
        self.target = Some(target);
        self.start()
    }
    fn cancel(&mut self) {
        if let Some(job) = &mut self.active {
            job.cancelled = true;
            let _ = fs::write(job.directory.join("cancel.flag"), b"cancel");
            if job.process.is_none() {
                self.active = None;
            }
            self.status = "中止を要求しました".into();
        }
    }
    fn save_settings(&self) -> Result<()> {
        fs::create_dir_all(&self.directory)?;
        fs::write(
            self.directory.join("settings.json"),
            serde_json::to_vec_pretty(&self.settings)?,
        )?;
        Ok(())
    }
    fn last_map(&self) -> Option<SavedMap> {
        plugin::data()
            .lock()
            .ok()
            .and_then(|d| d.maps.last().cloned())
    }
    fn check(&mut self) -> Result<()> {
        let map = self.last_map().context("保存済みの解析記録がありません")?;
        self.stale = host::check_saved_source(&map.source)?;
        self.status = if self.stale {
            "再解析が必要です（解析時点から入力設定が変更されています）".into()
        } else if map.result.validate(&map.job, true).is_err() {
            "保存したマップが不足しています。再解析が必要です".into()
        } else {
            "解析時点の入力設定と一致しています".into()
        };
        Ok(())
    }
    fn place(&mut self) -> Result<()> {
        let map = self.last_map().context("完了したマップがありません")?;
        host::place_map(&map, self.settings.output_layer)?;
        if let Ok(mut data) = plugin::data().lock()
            && let Some(last) = data.maps.last_mut()
        {
            last.placed_layer = Some(self.settings.output_layer);
        }
        self.status = format!(
            "レイヤー{}にマップを配置しました",
            self.settings.output_layer
        );
        Ok(())
    }
    fn command(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Capture(target) => {
                ensure!(self.active.is_none(), "解析中は対象を変更できません");
                self.accept((*target).map_err(anyhow::Error::msg)?);
                Ok(())
            }
            Command::Analyze => {
                self.capture()?;
                self.start()
            }
            Command::Cancel => {
                self.cancel();
                Ok(())
            }
            Command::Place => self.place(),
            Command::Check => self.check(),
        }
    }

    fn tick_job(&mut self) -> Result<Option<SavedMap>> {
        let Some(job) = &mut self.active else {
            return Ok(None);
        };
        ensure!(
            job.target.generation == GENERATION.load(Ordering::SeqCst),
            "プロジェクトが変わったため解析を中止しました"
        );
        if let Some(child) = &mut job.process {
            if let Ok(text) = read_shared(&job.directory.join("progress.json"))
                && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
            {
                self.status = format!(
                    "{} / {}: {}",
                    value["completed_frames"],
                    value["total_frames"],
                    value["message"].as_str().unwrap_or("解析中")
                );
            }
            if let Some(exit) = child.try_wait()? {
                if job.cancelled {
                    bail!("解析を中止しました（既存マップは変更していません）");
                }
                // 0xC0000135 (STATUS_DLL_NOT_FOUND): VC++ ランタイムが無いと起動直後にこれで終わる。
                if exit.code().map(|c| c as u32) == Some(0xC000_0135) {
                    bail!(
                        "推論ワーカーを起動できません。Microsoft Visual C++ 再頒布可能パッケージ（x64）をインストールしてください: https://aka.ms/vs/17/release/vc_redist.x64.exe"
                    );
                }
                if !exit.success() {
                    // CPUへは自動で切り替えない。案内を出し、同じ対象で再実行できるようにする。
                    if let Ok(text) = read_shared(&job.directory.join("progress.json"))
                        && let Some(guide) = gpu_failure_guide(&text)
                    {
                        self.gpu_retry = Some(job.target.clone());
                        bail!("{guide}");
                    }
                    let detail = fs::read_to_string(job.directory.join("worker_stderr.log"))
                        .unwrap_or_default();
                    bail!(
                        "解析に失敗しました: {exit}\n{}",
                        detail.chars().take(2000).collect::<String>()
                    );
                }
                let result: WorkerResult =
                    serde_json::from_str(&fs::read_to_string(job.directory.join("result.json"))?)?;
                result.validate(&job.spec, true)?;
                return Ok(Some(SavedMap {
                    source: job.target.source.clone(),
                    job: job.spec.clone(),
                    job_dir: job.directory.clone(),
                    result,
                    placed_layer: None,
                }));
            }
            return Ok(None);
        }
        if let Some(since) = job.waiting_since {
            match job.receiver.try_recv() {
                Ok(frame) => {
                    let image = frame.map_err(anyhow::Error::msg)?;
                    image::save_buffer(
                        job.spec
                            .input_dir
                            .join(format!("frame_{:06}.png", job.captured)),
                        &image.bytes,
                        image.width,
                        image.height,
                        image::ColorType::Rgba8,
                    )?;
                    job.captured += 1;
                    job.waiting_since = None;
                    self.status =
                        format!("フレーム取得: {} / {}", job.captured, job.spec.frame_count);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ensure!(
                        since.elapsed() < Duration::from_secs(60),
                        "画像取得がタイムアウトしました"
                    );
                    return Ok(None);
                }
                Err(mpsc::TryRecvError::Disconnected) => bail!("画像取得の接続が終了しました"),
            }
        }
        if job.captured == job.spec.frame_count {
            let mut command = std::process::Command::new(&self.settings.worker);
            command
                .arg("--job")
                .arg(job.directory.join("job.json"))
                .stdin(Stdio::null())
                .stdout(Stdio::from(fs::File::create(
                    job.directory.join("worker_stdout.log"),
                )?))
                .stderr(Stdio::from(fs::File::create(
                    job.directory.join("worker_stderr.log"),
                )?));
            #[cfg(windows)]
            command.creation_flags(0x08000000);
            job.process = Some(command.spawn().context("推論ワーカーを起動できません")?);
            self.status = "深度を解析中（再生処理とは独立）".into();
            return Ok(None);
        }
        host::validate_target(&job.target)?;
        let tx = job.sender.clone();
        let frame: u32 = (job.target.source.start + job.captured).try_into()?;
        let object = job.target.object;
        let apply_effects = job.target.source.apply_effects;
        // callback と一緒に破棄されるまで未完了として数える（終了時に待つ）。
        let pending = plugin::RENDERS.start();
        // レンダリング要求は必ず call_edit_section 内（メインスレッド）で出す。
        // 任意のスレッドから直接呼ぶと本体がアクセス違反で落ちることを実機で確認した（2026-11-18 P0）。
        // 要求自体は即座に戻り、画像はイベント通知スレッドのcallbackで届く。
        EDIT.call_edit_section(move |_section| {
            EDIT.rendering_object_video(object, frame, apply_effects, move |video| {
                let _pending = &pending;
                let packed = packed_rgba(video.buffer, video.width, video.height, video.pitch)
                    .map(|bytes| ImageFrame {
                        width: video.width,
                        height: video.height,
                        bytes,
                    })
                    .map_err(|e| e.to_string());
                let _ = tx.send(packed);
            })
        })??;
        job.waiting_since = Some(Instant::now());
        Ok(None)
    }

    fn update_jobs(&mut self) {
        let generation = GENERATION.load(Ordering::SeqCst);
        if generation != self.generation {
            self.cancel();
            self.active = None;
            self.target = None;
            self.gpu_retry = None;
            self.generation = generation;
            self.status = "プロジェクトを読み込みました。解析対象を選択してください".into();
        }
        for command in plugin::take_commands() {
            if let Err(error) = self.command(command) {
                self.status = format!("{error:#}");
            }
        }
        match self.tick_job() {
            Ok(Some(map)) => {
                self.active = None;
                let path = map.result.output_dir.display().to_string();
                let device = map.result.summary_note();
                if let Ok(mut data) = plugin::data().lock() {
                    data.maps.push(map);
                }
                self.status = format!("解析完了（{device}）: {path}");
                if self.auto_place {
                    // 配置の成否で表示が置き換わるため、使った装置を付け直す。
                    match self.place() {
                        Ok(()) => self.status = format!("{}（{device}）", self.status),
                        Err(error) => {
                            self.status =
                                format!("解析は完了（{device}）。配置は未完了: {error:#}");
                        }
                    }
                }
                let _ = EDIT.call_edit_section(|section| section.set_edited_state());
            }
            Ok(None) => {}
            Err(error) => {
                self.active = None;
                self.status = format!("{error:#}");
            }
        }
        let dirty = DIRTY.load(Ordering::SeqCst);
        if dirty != self.dirty && self.active.is_none() {
            self.dirty = dirty;
            if let Some(map) = self.last_map()
                && let Ok(true) = host::check_saved_source(&map.source)
            {
                self.stale = true;
                // GPU失敗の案内は、再実行や対象の変更まで残す。
                if self.gpu_retry.is_none() {
                    self.status =
                        "再解析が必要です（元の設定が変わりました。保存済みマップはそのままです）"
                            .into();
                }
            }
        }
        self.write_diagnostic();
    }
    fn write_diagnostic(&mut self) {
        let data = plugin::data().lock().ok();
        let value = serde_json::json!({"status": self.status, "busy": self.active.is_some(), "stale": self.stale,
            "map_count": data.as_ref().map(|d| d.maps.len()).unwrap_or(0),
            "last_map": data.as_ref().and_then(|d| d.maps.last()).map(|m| &m.result.output_dir)});
        let text = value.to_string();
        if text != self.last_diagnostic {
            let _ = fs::write(self.directory.join("status.json"), &text);
            self.last_diagnostic = text;
        }
    }
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        ui.ctx().request_repaint_after(Duration::from_millis(150));
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("深度マップ_Su");
            ui.label("解析した画像を保存し、再生中は保存済みマップだけを読みます。");
            if let Ok(error) = plugin::LOAD_ERROR.lock() && let Some(error) = &*error { ui.colored_label(egui::Color32::LIGHT_RED, error); }
            let busy = self.active.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                if ui.button("選択オブジェクトを対象にする").clicked()
                    && let Err(e) = self.capture() { self.status = format!("{e:#}"); }
                if let Some(target) = &self.target { ui.label(format!("{} / フレーム{}〜{}", target.source.name, target.source.start + 1, target.source.end + 1)); }
                ui.checkbox(&mut self.settings.apply_effects, "追加効果を含めて解析");
                mode_select(ui, &mut self.settings);
                ui.horizontal(|ui| { ui.label("配置レイヤー"); ui.add(egui::DragValue::new(&mut self.settings.output_layer).range(1..=10000)); });
                ui.checkbox(&mut self.auto_place, "解析完了時にマップを配置");
                if ui.button("解析して保存").clicked()
                    && let Err(e) = self.start() { self.status = format!("{e:#}"); }
            });
            if busy && ui.button("解析を中止").clicked() { self.cancel(); }
            ui.separator();
            ui.label(&self.status);
            if !busy
                && self.gpu_retry.is_some()
                && ui.button("CPUで再実行").clicked()
                && let Err(e) = self.retry_on_cpu()
            {
                self.status = format!("{e:#}");
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("最後のマップを配置")).clicked()
                    && let Err(e) = self.place() { self.status = format!("{e:#}"); }
                if ui.add_enabled(!busy, egui::Button::new("再解析の必要性を確認")).clicked()
                    && let Err(e) = self.check() { self.status = format!("{e:#}"); }
            });
            ui.collapsing("実行環境と保存先", |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    path_edit(ui, "推論ワーカー（depth_map_worker.exe）", &mut self.settings.worker);
                    path_edit(ui, "ONNXモデル（標準モード）", &mut self.settings.model);
                    path_edit(ui, "動画用モードのモデル（vda_s_weights.bin）", &mut self.settings.video_model);
                    path_edit(ui, "保存先フォルダー", &mut self.settings.cache_root);
                    ui.label("解析に使う装置");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.settings.device, Device::Cpu, "CPU");
                        ui.radio_value(&mut self.settings.device, Device::Gpu, "GPU（DirectML）");
                    });
                    ui.small("GPUで失敗した場合は解析を止めます。CPUに切り替えて実行し直してください。");
                    if ui.button("設定を保存").clicked() { match self.save_settings() { Ok(()) => self.status = "設定を保存しました".into(), Err(e) => self.status = format!("{e:#}") } }
                });
            });
            ui.small("速度変更等への自動追従はしません。必要な時に再解析してください。通知はこのUI内だけに表示します。");
        });
    }
}
/// ワーカーが書き換え中のファイルを読む。FILE_SHARE_DELETE を付けて開き、
/// 読んでいる最中でもワーカー側の os.replace（置き換え）を妨げない。
/// 付けないと置き換えが WinError 5 で失敗し、長い解析が途中で落ちた（2026-11-18 実機）。
fn read_shared(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        options.share_mode(0x1 | 0x2 | 0x4);
    }
    let mut text = String::new();
    options.open(path)?.read_to_string(&mut text)?;
    Ok(text)
}
/// 解析モードと、動画用モードの解像度の選択。次の解析から使い、設定に保存される。
fn mode_select(ui: &mut egui::Ui, settings: &mut Settings) {
    ui.label("解析モード");
    ui.radio_value(&mut settings.mode, Mode::Standard, "標準（写真・動画）");
    ui.radio_value(&mut settings.mode, Mode::Video, "動画用（ちらつき軽減）");
    if settings.mode == Mode::Video {
        ui.indent("video_resolution", |ui| {
            ui.label("解像度");
            let value = &mut settings.video_resolution;
            ui.radio_value(value, VideoResolution::Auto, "自動");
            ui.radio_value(value, VideoResolution::Standard, "標準（294×518）");
            ui.radio_value(value, VideoResolution::High, "高精細（518×924）");
            ui.small("自動は、GPUの空きVRAMが6GB以上なら高精細、それ以外は標準です。");
        });
    }
}
fn path_edit(ui: &mut egui::Ui, label: &str, path: &mut PathBuf) {
    ui.label(label);
    let mut value = path.to_string_lossy().into_owned();
    if ui.text_edit_singleline(&mut value).changed() {
        *path = Path::new(&value).to_path_buf();
    }
}
/// 画面。状態は駆動スレッドと共有し、ドックが非表示でも解析は止まらない。
pub struct DepthView {
    _handle: AviUtl2EframeHandle,
    app: Arc<Mutex<DepthApp>>,
}
impl DepthView {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        handle: AviUtl2EframeHandle,
        app: Arc<Mutex<DepthApp>>,
    ) -> Self {
        cc.egui_ctx.set_fonts(aviutl2_eframe::aviutl2_fonts());
        Self {
            _handle: handle,
            app,
        }
    }
}
impl eframe::App for DepthView {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // 駆動スレッドの処理中はロックの空きを待つ。ただし終了が始まったら待たない
        // （駆動スレッドがメインスレッド待ちのままだと、画面の切り離しと相互待ちになる）。
        while !SHUTDOWN.load(Ordering::SeqCst) && !crate::detach::host_closing() {
            match self.app.try_lock() {
                Ok(mut app) => return app.draw(ui),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
                Err(TryLockError::Poisoned(_)) => return,
            }
        }
    }
}
impl Drop for DepthApp {
    fn drop(&mut self) {
        self.cancel();
        self.active = None;
    }
}
