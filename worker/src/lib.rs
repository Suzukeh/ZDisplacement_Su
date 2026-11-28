//! 深度推定ワーカーの本体。プラグインとは `job.json` / `progress.json` / `result.json` /
//! `cancel.flag` のファイル契約（v1）だけでやり取りし、AviUtl2のAPIは呼ばない。
//!
//! 推論エンジン（ONNX Runtime）を `DepthModel` に閉じ込め、それ以外（入力検証・正規化・
//! ファイル書き出し・中止）はモデル無しでテストできるようにしている。
pub mod vda;
#[cfg(windows)]
pub mod vram;

use anyhow::{Context, Result, bail, ensure};
pub use depth_map_core::job::Device;
use depth_map_core::job::{GPU_FAILED_STAGE, JobSpec, Mode};
use image::{ImageBuffer, Luma, RgbImage, imageops::FilterType};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// ImageNet の平均・標準偏差（Depth Anything V2 の前処理）。
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
/// 入力サイズが可変のモデルで使う一辺（14の倍数）。
pub const DEFAULT_SIDE: u32 = 518;

/// ワーカーの終了コード。
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_CANCELLED: i32 = 2;

/// 1枚のRGB画像から、同じサイズの相対深度（大きいほど手前）を返す。
pub trait DepthModel {
    fn infer(&mut self, image: &RgbImage) -> Result<ImageBuffer<Luma<f32>, Vec<f32>>>;
}

/// エラー理由を progress.json に残せる形にする。ONNX Runtime が返すWindowsのエラー文は
/// ANSI（日本語環境ではCP932）なので、文字化けする位置より前だけを使う。
pub fn clean_reason(text: &str) -> String {
    let readable = text.split('\u{FFFD}').next().unwrap_or("").trim();
    let mut end = readable.len().min(500);
    while !readable.is_char_boundary(end) {
        end -= 1;
    }
    readable[..end].to_string()
}

/// GPU（DirectML）の読み込みや推論の失敗。CPUへは切り替えずに解析を止め、UIがCPUでの
/// 再実行を勧められるように、他の失敗と区別する。中身は `clean_reason` 済みの原因。
#[derive(Debug)]
pub struct GpuFailure(pub String);

impl std::fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GPUでの解析に失敗しました: {}", self.0)
    }
}

impl std::error::Error for GpuFailure {}

/// モデルの読み込み・推論で起きたエラー。GPUを使っていたなら `GpuFailure` にする。
fn model_error(device: Device, error: anyhow::Error) -> anyhow::Error {
    match device {
        Device::Gpu => GpuFailure(clean_reason(&format!("{error:#}"))).into(),
        Device::Cpu => error,
    }
}

/// 入力画像をモデル入力（NCHW, f32, 正規化済み）へ変換する。
pub fn preprocess(image: &RgbImage, width: u32, height: u32) -> Vec<f32> {
    let resized = image::imageops::resize(image, width, height, FilterType::CatmullRom);
    let plane = (width * height) as usize;
    let mut tensor = vec![0f32; plane * 3];
    for (index, pixel) in resized.pixels().enumerate() {
        for channel in 0..3 {
            tensor[channel * plane + index] =
                (pixel[channel] as f32 / 255.0 - MEAN[channel]) / STD[channel];
        }
    }
    tensor
}

/// モデル出力（任意サイズ）を元画像サイズへ戻す。
/// `image::imageops::resize` は f32 画素を0〜1に丸めるため使わない（深度値は2〜5程度になる）。
pub fn postprocess(
    depth: Vec<f32>,
    width: u32,
    height: u32,
    target_width: u32,
    target_height: u32,
) -> Result<ImageBuffer<Luma<f32>, Vec<f32>>> {
    ensure!(
        depth.len() == (width * height) as usize,
        "モデル出力の画素数が一致しません"
    );
    let horizontal = resample_rows(
        &depth,
        width as usize,
        height as usize,
        target_width as usize,
    );
    let transposed = transpose(&horizontal, target_width as usize, height as usize);
    let vertical = resample_rows(
        &transposed,
        height as usize,
        target_width as usize,
        target_height as usize,
    );
    let output = transpose(&vertical, target_height as usize, target_width as usize);
    ImageBuffer::from_raw(target_width, target_height, output).context("深度画像を作れません")
}

/// Catmull-Rom（a=-0.5）の3次補間カーネル。PILの BICUBIC と同じ係数。
fn cubic(x: f32) -> f32 {
    const A: f32 = -0.5;
    let x = x.abs();
    if x < 1.0 {
        ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        (((x - 5.0) * x + 8.0) * x - 4.0) * A
    } else {
        0.0
    }
}

/// 各行を `from` 画素から `to` 画素へ再標本化する。縮小時はカーネル幅を広げて
/// 面積平均に近づける（PILの resize と同じ考え方。エイリアシングを防ぐ）。
fn resample_rows(data: &[f32], from: usize, rows: usize, to: usize) -> Vec<f32> {
    let scale = from as f32 / to as f32;
    let stretch = scale.max(1.0);
    let support = 2.0 * stretch;
    let taps: Vec<(usize, Vec<f32>)> = (0..to)
        .map(|i| {
            let center = (i as f32 + 0.5) * scale;
            let first = ((center - support).floor().max(0.0)) as usize;
            let last = ((center + support).ceil() as usize).min(from);
            let mut weights: Vec<f32> = (first..last)
                .map(|x| cubic((x as f32 + 0.5 - center) / stretch))
                .collect();
            let sum: f32 = weights.iter().sum();
            if sum != 0.0 {
                weights.iter_mut().for_each(|w| *w /= sum);
            }
            (first, weights)
        })
        .collect();
    let mut out = vec![0f32; to * rows];
    for row in 0..rows {
        let source = &data[row * from..(row + 1) * from];
        for (i, (first, weights)) in taps.iter().enumerate() {
            out[row * to + i] = weights
                .iter()
                .enumerate()
                .map(|(k, w)| source[first + k] * w)
                .sum();
        }
    }
    out
}

fn transpose(data: &[f32], width: usize, height: usize) -> Vec<f32> {
    let mut out = vec![0f32; data.len()];
    for y in 0..height {
        for x in 0..width {
            out[x * height + y] = data[y * width + x];
        }
    }
    out
}

/// クリップ全体で共通の範囲を使って0〜255へ。フレームごとの明るさの揺れを避ける。
pub fn normalize(value: f32, low: f32, high: f32) -> u8 {
    let span = high - low;
    if !value.is_finite() || span <= 1e-12 {
        return 0;
    }
    ((value - low) * (255.0 / span)).clamp(0.0, 255.0) as u8
}

/// 置き換え書き込み。Windowsでは読み手がファイルを開いている瞬間の置き換えが
/// アクセス拒否になるため、短い間隔で再試行する（2026-11-18 実機で長い解析が落ちた原因）。
pub fn write_atomic(path: &Path, bytes: &[u8], retry: Duration) -> Result<()> {
    let parent = path.parent().context("保存先のフォルダーがありません")?;
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .context("保存先のファイル名がありません")?
        .to_string_lossy();
    let temp = parent.join(format!("{name}.{}.tmp", std::process::id()));
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    let deadline = Instant::now() + retry;
    loop {
        match std::fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                return Err(error).with_context(|| format!("{} を書き込めません", path.display()));
            }
        }
    }
}

pub struct Job {
    pub spec: JobSpec,
    pub directory: PathBuf,
}

impl Job {
    /// `job.json` を読み、契約v1の条件を確かめる。
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("{} を読めません", path.display()))?;
        let spec: JobSpec = serde_json::from_str(&text).context("job.json の形式が不正です")?;
        ensure!(spec.version == 1, "version must be 1");
        ensure!(
            spec.frame_count > 0,
            "frame_count must be a positive integer"
        );
        ensure!(
            spec.fps_num > 0 && spec.fps_den > 0,
            "fps_num / fps_den must be positive integers"
        );
        for (key, value) in [
            ("input_dir", &spec.input_dir),
            ("output_dir", &spec.output_dir),
            ("model_path", &spec.model_path),
        ] {
            ensure!(value.is_absolute(), "{key} must be an absolute path");
        }
        let directory = path
            .canonicalize()
            .unwrap_or_else(|_| path.to_path_buf())
            .parent()
            .context("job.json のフォルダーがありません")?
            .to_path_buf();
        Ok(Self { spec, directory })
    }

    pub fn frame_path(&self, index: usize) -> PathBuf {
        self.spec.input_dir.join(format!("frame_{index:06}.png"))
    }

    /// 全フレームがあることを確かめ、作業用と出力用のフォルダーを作る。
    fn prepare(&self) -> Result<()> {
        for index in 0..self.spec.frame_count {
            ensure!(
                self.frame_path(index).is_file(),
                "missing input frame: frame_{index:06}.png"
            );
        }
        std::fs::create_dir_all(self.directory.join("raw"))?;
        std::fs::create_dir_all(&self.spec.output_dir)?;
        Ok(())
    }

    fn read_frame(&self, index: usize) -> Result<RgbImage> {
        Ok(image::open(self.frame_path(index))
            .with_context(|| format!("frame_{index:06}.png を読めません"))?
            .to_rgb8())
    }

    /// 8bitの深度（RGB同値）を保存し、そのフレームの作業ファイルを消す。
    fn save_depth(&self, index: usize, width: u32, height: u32, rgb: Vec<u8>) -> Result<()> {
        RgbImage::from_raw(width, height, rgb)
            .context("深度画像を作れません")?
            .save(self.spec.output_dir.join(format!("depth_{index:06}.png")))?;
        let _ = std::fs::remove_file(self.raw_path(index));
        Ok(())
    }

    fn raw_path(&self, index: usize) -> PathBuf {
        self.directory
            .join("raw")
            .join(format!("depth_{index:06}.f32"))
    }

    /// 失敗したジョブの書きかけを消す。このジョブが作るファイルだけを対象にし、
    /// フォルダーは空になった場合だけ消す。
    fn discard_work_files(&self) {
        for index in 0..self.spec.frame_count {
            let _ = std::fs::remove_file(self.raw_path(index));
        }
        let _ = std::fs::remove_dir(self.directory.join("raw"));
        let _ = std::fs::remove_dir(&self.spec.output_dir);
    }

    pub fn cancelled(&self) -> bool {
        self.directory.join("cancel.flag").exists()
    }

    pub fn progress(&self, status: &str, stage: &str, done: usize, message: &str) -> Result<()> {
        let value = serde_json::json!({
            "status": status, "stage": stage, "completed_frames": done,
            "total_frames": self.spec.frame_count, "message": message,
        });
        write_atomic(
            &self.directory.join("progress.json"),
            value.to_string().as_bytes(),
            Duration::from_secs(5),
        )
    }
}

/// 実行結果。中止は異常ではないので区別する。
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Cancelled,
}

/// 標準モードのジョブ全体。`load` は指定装置のモデルを作る（テストでは偽モデルに差し替える）。
pub fn run_standard(
    job: &Job,
    load: impl FnOnce(Device) -> Result<Box<dyn DepthModel>>,
) -> Result<Outcome> {
    let device = job.spec.device;
    let mut model = load(device).map_err(|e| model_error(device, e))?;
    run(job, model.as_mut())
}

/// 実行結果を終了コードにする。異常は作業ファイルを消し、理由を progress.json と標準エラーに残す。
/// GPUの失敗は stage を `gpu_failed` にする。
pub fn conclude(job: &Job, result: Result<Outcome>) -> i32 {
    match result {
        Ok(Outcome::Completed) => EXIT_OK,
        Ok(Outcome::Cancelled) => EXIT_CANCELLED,
        Err(error) => {
            job.discard_work_files();
            let (stage, message) = match error.downcast_ref::<GpuFailure>() {
                Some(failure) => (GPU_FAILED_STAGE, failure.0.clone()),
                None => ("error", format!("{error:#}")),
            };
            let _ = job.progress("error", stage, 0, &message);
            eprintln!("depth worker: {error:#}");
            EXIT_ERROR
        }
    }
}

/// ジョブ全体を実行する。メモリを一定に保つため、推論結果はいったん raw/ にf32で書き、
/// 全フレームの最小・最大が分かってから8bit PNGへ変換する。
pub fn run(job: &Job, model: &mut dyn DepthModel) -> Result<Outcome> {
    let total = job.spec.frame_count;
    job.prepare()?;
    let mut size = None;
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for index in 0..total {
        if job.cancelled() {
            job.progress("cancelled", "cancelled", index, "cancel.flag detected")?;
            return Ok(Outcome::Cancelled);
        }
        let image = job.read_frame(index)?;
        let dimensions = image.dimensions();
        match size {
            None => size = Some(dimensions),
            Some(first) if first != dimensions => bail!(
                "input frame size changed at frame_{index:06}.png: {dimensions:?} != {first:?}"
            ),
            _ => {}
        }
        let depth = model
            .infer(&image)
            .map_err(|e| model_error(job.spec.device, e))?;
        ensure!(
            depth.dimensions() == dimensions,
            "深度マップのサイズが入力と一致しません"
        );
        let mut bytes = Vec::with_capacity(depth.len() * 4);
        for value in depth.iter() {
            if value.is_finite() {
                low = low.min(*value);
                high = high.max(*value);
            }
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(job.raw_path(index), bytes)?;
        job.progress("running", "inference", index + 1, "")?;
    }
    ensure!(low.is_finite(), "model produced no finite depth values");
    let (width, height) = size.context("フレームがありません")?;
    for index in 0..total {
        let raw = std::fs::read(job.raw_path(index))?;
        let gray: Vec<u8> = raw
            .chunks_exact(4)
            .flat_map(|c| {
                let v = normalize(f32::from_le_bytes([c[0], c[1], c[2], c[3]]), low, high);
                [v, v, v]
            })
            .collect();
        job.save_depth(index, width, height, gray)?;
    }
    write_result(
        job,
        &RunRecord {
            width,
            height,
            low,
            high,
            extra: serde_json::json!({"mode": Mode::Standard}),
        },
    )?;
    Ok(Outcome::Completed)
}

/// result.json に書く値。
struct RunRecord {
    width: u32,
    height: u32,
    low: f32,
    high: f32,
    /// モードや解像度などの追加項目。
    extra: serde_json::Value,
}

/// 全PNGを書いた後の後始末と、result.json・progress.json の完了記録。
fn write_result(job: &Job, record: &RunRecord) -> Result<()> {
    let total = job.spec.frame_count;
    let _ = std::fs::remove_dir(job.directory.join("raw"));
    let mut result = serde_json::json!({
        "version": 1, "status": "completed",
        "output_dir": job.spec.output_dir, "frame_count": total,
        "fps_num": job.spec.fps_num, "fps_den": job.spec.fps_den,
        "width": record.width, "height": record.height, "source_hash": job.spec.source_hash,
        "model_sha256": file_sha256(&job.spec.model_path)?,
        "normalization_min": record.low, "normalization_max": record.high,
        "device_used": job.spec.device,
    });
    if let Some(extra) = record.extra.as_object() {
        for (key, value) in extra {
            result[key.as_str()] = value.clone();
        }
    }
    write_atomic(
        &job.directory.join("result.json"),
        serde_json::to_vec(&result)?.as_slice(),
        Duration::from_secs(5),
    )?;
    job.progress("completed", "completed", total, "")
}

pub fn file_sha256(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// ONNX Runtime（CPU または DirectML）で動く Depth Anything V2 系モデル。
pub struct OnnxDepth {
    session: ort::session::Session,
    width: u32,
    height: u32,
}

/// DirectML のアダプター番号を固定する環境変数（検証用）。存在しない番号を指定すると
/// GPUの初期化が失敗するので、GPUの失敗を再現できる。
pub const DML_DEVICE_ENV: &str = "DEPTH_MAP_DML_DEVICE_ID";

/// `device` のモデルを作る。`dml_device` が無ければ、高性能側のGPUを選ぶ。
pub fn load_onnx(
    path: &Path,
    device: Device,
    dml_device: Option<i32>,
) -> Result<Box<dyn DepthModel>> {
    Ok(match device {
        Device::Cpu => Box::new(OnnxDepth::load(path)?),
        Device::Gpu => Box::new(OnnxDepth::load_gpu(path, dml_device)?),
    })
}

/// プロセスで共有する ONNX Runtime の environment。2つ目は作れないため、
/// 動画用モードの3つのセッションも同じものを使う。
fn environment() -> Result<&'static ort::environment::Environment> {
    static ENVIRONMENT: OnceLock<std::result::Result<ort::environment::Environment, String>> =
        OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| {
            ort::environment::init()
                .with_name("depth_map_worker")
                // ONNX Runtime の利用状況送信（テレメトリ）を明示的に無効にする。画像も外部へ送らない。
                .with_telemetry(false)
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("ONNX Runtime を初期化できません: {e}"))
}

/// DirectML 実行プロバイダー。登録に失敗したら黙って CPU で動かさず、エラーにする。
fn directml(device_id: Option<i32>) -> ort::ep::ExecutionProviderDispatch {
    use ort::ep::directml::{DirectML, PerformancePreference};
    let provider = match device_id {
        Some(id) => DirectML::default().with_device_id(id),
        // 内蔵GPUと外部GPUがあるPCでは、高性能側を使う。
        None => {
            DirectML::default().with_performance_preference(PerformancePreference::HighPerformance)
        }
    };
    provider.build().error_on_failure()
}

/// CPU（`gpu` が None）または指定の実行プロバイダーでセッションを作る。
fn open_session(
    path: &Path,
    gpu: Option<ort::ep::ExecutionProviderDispatch>,
) -> Result<ort::session::Session> {
    ensure!(path.is_file(), "model not found: {}", path.display());
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let environment = environment()?;
    let mut builder = ort::session::Session::builder(environment)
        .map_err(|e| anyhow::anyhow!("ONNX Runtime を初期化できません: {e}"))?
        .with_intra_threads(threads)
        .map_err(|e| anyhow::anyhow!("スレッド数を設定できません: {e}"))?;
    if let Some(provider) = gpu {
        // DirectML はメモリパターンと並列実行に対応していない。
        builder = builder
            .with_memory_pattern(false)
            .map_err(|e| anyhow::anyhow!("DirectML を設定できません: {e}"))?
            .with_parallel_execution(false)
            .map_err(|e| anyhow::anyhow!("DirectML を設定できません: {e}"))?
            .with_execution_providers([provider])
            .map_err(|e| anyhow::anyhow!("DirectML を初期化できません: {e}"))?;
    }
    builder
        .commit_from_file(path)
        .map_err(|e| anyhow::anyhow!("モデルを読み込めません: {e}"))
}

impl OnnxDepth {
    /// CPUで推論するモデル。
    pub fn load(path: &Path) -> Result<Self> {
        Self::build(path, None)
    }

    /// DirectML（GPU）で推論するモデル。
    pub fn load_gpu(path: &Path, device_id: Option<i32>) -> Result<Self> {
        Self::build(path, Some(directml(device_id)))
    }

    fn build(path: &Path, gpu: Option<ort::ep::ExecutionProviderDispatch>) -> Result<Self> {
        let session = open_session(path, gpu)?;
        // 入力サイズが固定のモデルはその値を、可変（-1）のモデルは既定の518を使う。
        let (mut width, mut height) = (DEFAULT_SIDE, DEFAULT_SIDE);
        if let Some(shape) = session.inputs()[0].dtype().tensor_shape() {
            ensure!(
                shape.len() == 4,
                "model input must be rank 4, got {shape:?}"
            );
            if shape[2] > 0 {
                height = shape[2] as u32;
            }
            if shape[3] > 0 {
                width = shape[3] as u32;
            }
        }
        Ok(Self {
            session,
            width,
            height,
        })
    }
}

impl DepthModel for OnnxDepth {
    fn infer(&mut self, image: &RgbImage) -> Result<ImageBuffer<Luma<f32>, Vec<f32>>> {
        let tensor = preprocess(image, self.width, self.height);
        let input = ort::value::Tensor::from_array((
            [1usize, 3, self.height as usize, self.width as usize],
            tensor,
        ))
        .map_err(|e| anyhow::anyhow!("入力テンソルを作れません: {e}"))?;
        let outputs = self
            .session
            .run(ort::inputs![input])
            .map_err(|e| anyhow::anyhow!("推論に失敗しました: {e}"))?;
        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow::anyhow!("出力を読めません: {e}"))?;
        let dims: Vec<i64> = shape.iter().copied().filter(|d| *d != 1).collect();
        ensure!(
            dims.len() == 2,
            "model output must reduce to 2D, got shape {:?}",
            &shape[..]
        );
        postprocess(
            data.to_vec(),
            dims[1] as u32,
            dims[0] as u32,
            image.width(),
            image.height(),
        )
    }
}
