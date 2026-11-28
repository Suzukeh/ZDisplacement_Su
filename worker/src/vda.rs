//! 動画用モード（Video Depth Anything Small、略称 VDA）。
//!
//! 32枚の窓を22枚ずつ進めて推論し、窓ごとの深度を公式実装
//! （https://github.com/DepthAnything/Video-Depth-Anything の video_depth.py）と同じ方法で
//! つなぐ。ONNX は3分割（フレーム毎エンコーダ → 窓の時間処理 → フレーム毎デコーダ）で、
//! 隣の窓と共有するフレームのエンコーダ結果は使い回す。
//!
//! 公式との違いは、窓の整列をモデル解像度で行い、元の大きさへの拡大を最後に回す点
//! （メモリと時間の節約。差は docs/DEVELOPMENT.md の検証結果を参照）。
use crate::{
    FALLBACK_NOTICE, Job, MEAN, Outcome, RunRecord, STD, directml, environment, normalize,
    open_session, report_fallback, write_result,
};
use anyhow::{Context, Result, ensure};
use depth_map_core::job::{Device, Mode, VideoResolution};
use image::RgbImage;
use ort::session::Session;
use ort::value::{DynValue, TensorRef};
use std::collections::HashMap;
use std::path::Path;

/// 窓の長さ（時間処理の入力枚数。ONNXの形状に固定されている）。
pub const WINDOW: usize = 32;
/// 前の窓と重ねる枚数。
const OVERLAP: usize = 10;
/// 窓が進む枚数。
pub const STEP: usize = WINDOW - OVERLAP;
/// 重なりのうち線形補間する枚数。残りの2枚は scale / shift の推定に使う。
const INTERP: usize = 8;
const ALIGN: usize = OVERLAP - INTERP;
/// 次の窓の先頭10枚へ写す、前の窓の位置。
const KEYFRAMES: [usize; OVERLAP] = [0, 12, 24, 25, 26, 27, 28, 29, 30, 31];
/// クリップ全体でこの範囲の外を切り捨てて8bit化する。最小・最大を使うと、外れ値や
/// ショット間の値の差で1フレームの階調幅が縮む。
const LOW_QUANTILE: f64 = 0.005;
const HIGH_QUANTILE: f64 = 0.995;
/// 解像度が自動のとき、高精細を選ぶのに必要な空きVRAM。518×924 の専用メモリは約4.9GBで、
/// 不足してもエラーにならず共有メモリへ退避して極端に遅くなるため、余裕を持たせる。
pub const HIGH_FREE_VRAM: u64 = 6 << 30;

/// 形状とデータ。ONNXの分割点を通る値。
pub type Blob = (Vec<usize>, Vec<f32>);

/// 1フレーム分のエンコーダ出力。
#[derive(Default)]
pub struct Features {
    pub r1: Blob,
    pub r2: Blob,
    pub l3: Blob,
    pub l4: Blob,
}

/// モデル入力の大きさ（14の倍数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelShape {
    pub height: u32,
    pub width: u32,
}

impl ModelShape {
    fn pixels(self) -> usize {
        self.height as usize * self.width as usize
    }
}

/// 3分割した推論。テストでは偽モデルに差し替える。
pub trait VideoModel {
    /// `[3, H, W]` の正規化済み入力 → 特徴。
    fn encode(&mut self, input: Vec<f32>) -> Result<Features>;
    /// 32枚の特徴 → 窓全体の中間出力。
    fn temporal(&mut self, window: &[&Features]) -> Result<Blob>;
    /// 窓の `index` 番目の深度（`H * W`）。
    fn decode(&mut self, p3: &Blob, index: usize, features: &Features) -> Result<Vec<f32>>;
}

/// 各窓の入力フレーム番号。末尾は最後のフレームを繰り返して埋め、2つ目以降の窓の先頭10枚は
/// 前の窓の KEYFRAMES の位置のフレームにする。
pub fn window_plan(frames: usize) -> Vec<[usize; WINDOW]> {
    let last = frames.saturating_sub(1);
    let mut plan: Vec<[usize; WINDOW]> = Vec::new();
    for start in (0..frames).step_by(STEP) {
        let mut ids: [usize; WINDOW] = std::array::from_fn(|i| (start + i).min(last));
        if let Some(previous) = plan.last() {
            for (slot, &key) in ids.iter_mut().zip(&KEYFRAMES) {
                *slot = previous[key];
            }
        }
        plan.push(ids);
    }
    plan
}

/// `prediction * scale + shift ≈ target` の最小二乗解。解が定まらなければ変換しない。
pub fn scale_and_shift(prediction: &[&[f32]], target: &[&[f32]]) -> (f32, f32) {
    let (mut pp, mut p, mut n, mut pt, mut t) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for (a, b) in prediction.iter().zip(target) {
        for (&x, &y) in a.iter().zip(b.iter()) {
            let (x, y) = (f64::from(x), f64::from(y));
            pp += x * x;
            p += x;
            n += 1.0;
            pt += x * y;
            t += y;
        }
    }
    let det = pp * n - p * p;
    let scale = (n * pt - p * t) / det;
    let shift = (pp * t - p * pt) / det;
    if det != 0.0 && scale.is_finite() && shift.is_finite() {
        (scale as f32, shift as f32)
    } else {
        (1.0, 0.0)
    }
}

/// 窓ごとの深度を1本の系列につなぐ。最初の窓の尺度が全体の基準になる。
#[derive(Default)]
pub struct Aligner {
    /// 次の窓と補間するため、まだ確定していないフレーム。
    pending: Vec<Vec<f32>>,
    /// 整列の基準（最初のフレームと、直前の窓の12番目）。
    reference: Vec<Vec<f32>>,
}

impl Aligner {
    /// 1窓分（32枚）を受け取り、確定したフレームを順に返す。
    pub fn push(&mut self, mut window: Vec<Vec<f32>>) -> Vec<Vec<f32>> {
        assert_eq!(window.len(), WINDOW);
        if self.reference.is_empty() {
            self.reference = KEYFRAMES[..ALIGN]
                .iter()
                .map(|&k| window[k].clone())
                .collect();
            self.pending = window;
        } else {
            let prediction: Vec<&[f32]> = window[..ALIGN].iter().map(Vec::as_slice).collect();
            let target: Vec<&[f32]> = self.reference.iter().map(Vec::as_slice).collect();
            let (scale, shift) = scale_and_shift(&prediction, &target);
            for depth in &mut window[ALIGN..] {
                depth
                    .iter_mut()
                    .for_each(|v| *v = (*v * scale + shift).max(0.0));
            }
            let start = self.pending.len() - INTERP;
            for (i, (old, new)) in self.pending[start..]
                .iter_mut()
                .zip(&window[ALIGN..OVERLAP])
                .enumerate()
            {
                let weight = i as f32 / (INTERP - 1) as f32;
                old.iter_mut()
                    .zip(new)
                    .for_each(|(a, b)| *a = *a * (1.0 - weight) + b * weight);
            }
            self.reference.truncate(1);
            self.reference.push(window[KEYFRAMES[1]].clone());
            self.pending.extend(window.drain(OVERLAP..));
        }
        let keep = self.pending.split_off(self.pending.len() - INTERP);
        std::mem::replace(&mut self.pending, keep)
    }

    /// 残りのフレーム。
    pub fn finish(&mut self) -> Vec<Vec<f32>> {
        std::mem::take(&mut self.pending)
    }
}

/// OpenCV の INTER_CUBIC（a=-0.75、端は複製、縮小でもカーネル幅は変えない）の係数。
/// 公式の前処理と同じ入力にするため、標準モードの Catmull-Rom は使わない。
fn cubic_taps(from: usize, to: usize) -> Vec<([usize; 4], [f32; 4])> {
    const A: f32 = -0.75;
    let scale = from as f64 / to as f64;
    (0..to)
        .map(|i| {
            let center = (i as f64 + 0.5) * scale - 0.5;
            let base = center.floor();
            let t = (center - base) as f32;
            let c0 = ((A * (t + 1.0) - 5.0 * A) * (t + 1.0) + 8.0 * A) * (t + 1.0) - 4.0 * A;
            let c1 = ((A + 2.0) * t - (A + 3.0)) * t * t + 1.0;
            let u = 1.0 - t;
            let c2 = ((A + 2.0) * u - (A + 3.0)) * u * u + 1.0;
            let index = std::array::from_fn(|k| {
                (base as isize - 1 + k as isize).clamp(0, from as isize - 1) as usize
            });
            (index, [c0, c1, c2, 1.0 - c0 - c1 - c2])
        })
        .collect()
}

/// 1平面の3次補間。
pub fn resize_cubic(
    data: &[f32],
    width: usize,
    height: usize,
    target_width: usize,
    target_height: usize,
) -> Vec<f32> {
    let horizontal = cubic_taps(width, target_width);
    let mut rows = vec![0f32; target_width * height];
    for (source, out) in data
        .chunks_exact(width)
        .zip(rows.chunks_exact_mut(target_width))
    {
        for (value, (index, weight)) in out.iter_mut().zip(&horizontal) {
            *value = (0..4).map(|k| source[index[k]] * weight[k]).sum();
        }
    }
    let mut output = vec![0f32; target_width * target_height];
    for (out, (index, weight)) in output
        .chunks_exact_mut(target_width)
        .zip(cubic_taps(height, target_height))
    {
        for k in 0..4 {
            let source = &rows[index[k] * target_width..(index[k] + 1) * target_width];
            out.iter_mut()
                .zip(source)
                .for_each(|(o, s)| *o += s * weight[k]);
        }
    }
    output
}

/// 四隅をそろえる双線形補間（torch の `align_corners=True`、公式の後処理と同じ）。
pub fn resize_aligned(
    data: &[f32],
    width: usize,
    height: usize,
    target_width: usize,
    target_height: usize,
) -> Vec<f32> {
    let taps = |from: usize, to: usize| -> Vec<(usize, usize, f32)> {
        let step = if to > 1 {
            (from - 1) as f64 / (to - 1) as f64
        } else {
            0.0
        };
        (0..to)
            .map(|i| {
                let position = i as f64 * step;
                let low = (position.floor() as usize).min(from - 1);
                (low, (low + 1).min(from - 1), (position - low as f64) as f32)
            })
            .collect()
    };
    let columns = taps(width, target_width);
    let mut output = Vec::with_capacity(target_width * target_height);
    for (y0, y1, wy) in taps(height, target_height) {
        let top = &data[y0 * width..(y0 + 1) * width];
        let bottom = &data[y1 * width..(y1 + 1) * width];
        output.extend(columns.iter().map(|&(x0, x1, wx)| {
            let a = top[x0] * (1.0 - wx) + top[x1] * wx;
            let b = bottom[x0] * (1.0 - wx) + bottom[x1] * wx;
            a * (1.0 - wy) + b * wy
        }));
    }
    output
}

/// 公式と同じ前処理（0〜1にしてから形状へ引き伸ばし、ImageNet の平均・標準偏差で正規化）。
pub fn preprocess_video(image: &RgbImage, shape: ModelShape) -> Vec<f32> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let mut tensor = Vec::with_capacity(3 * shape.pixels());
    for channel in 0..3 {
        let plane: Vec<f32> = image
            .pixels()
            .map(|pixel| pixel[channel] as f32 / 255.0)
            .collect();
        let resized = resize_cubic(
            &plane,
            width,
            height,
            shape.width as usize,
            shape.height as usize,
        );
        tensor.extend(resized.iter().map(|v| (v - MEAN[channel]) / STD[channel]));
    }
    tensor
}

/// パーセンタイル用の度数分布。全画素を並べ替えずに、クリップの長さに依らないメモリで求める。
pub struct Histogram {
    low: f32,
    high: f32,
    bins: Vec<u64>,
    count: u64,
}

impl Histogram {
    const BINS: usize = 1 << 16;

    /// `low`・`high` は事前に調べた最小・最大。
    pub fn new(low: f32, high: f32) -> Self {
        Self {
            low,
            high,
            bins: vec![0; Self::BINS],
            count: 0,
        }
    }

    pub fn add(&mut self, values: &[f32]) {
        let span = f64::from(self.high) - f64::from(self.low);
        let scale = if span > 0.0 {
            Self::BINS as f64 / span
        } else {
            0.0
        };
        for &value in values.iter().filter(|v| v.is_finite()) {
            let bin = ((f64::from(value) - f64::from(self.low)) * scale) as usize;
            self.bins[bin.min(Self::BINS - 1)] += 1;
            self.count += 1;
        }
    }

    /// 分位点（numpy の線形補間と同じ順位）。誤差は (最大 - 最小) / 65536 程度。
    pub fn quantile(&self, q: f64) -> f32 {
        if self.count == 0 || self.high <= self.low {
            return self.low;
        }
        let rank = q * (self.count - 1) as f64;
        let width = (f64::from(self.high) - f64::from(self.low)) / Self::BINS as f64;
        let mut before = 0u64;
        for (index, &count) in self.bins.iter().enumerate() {
            if count > 0 && (before + count) as f64 > rank {
                let inside = ((rank - before as f64 + 0.5) / count as f64).clamp(0.0, 1.0);
                return (f64::from(self.low) + (index as f64 + inside) * width) as f32;
            }
            before += count;
        }
        self.high
    }
}

/// 解像度と素材の向きから形状を決める。正方形は横長として扱い、16:9 以外は引き伸ばす。
pub fn model_shape(resolution: VideoResolution, width: u32, height: u32) -> ModelShape {
    let (short, long) = match resolution {
        VideoResolution::High => (518, 924),
        VideoResolution::Auto | VideoResolution::Standard => (294, 518),
    };
    if width >= height {
        ModelShape {
            height: short,
            width: long,
        }
    } else {
        ModelShape {
            height: long,
            width: short,
        }
    }
}

/// 自動を、実際に使う装置と空きVRAM（取得できなければ None）で解決する。
pub fn resolve_resolution(
    requested: VideoResolution,
    device: Device,
    free_vram: Option<u64>,
) -> VideoResolution {
    match requested {
        VideoResolution::Auto
            if device == Device::Gpu && free_vram.is_some_and(|free| free >= HIGH_FREE_VRAM) =>
        {
            VideoResolution::High
        }
        VideoResolution::Auto => VideoResolution::Standard,
        other => other,
    }
}

/// 推論の失敗（CPUでやり直す対象）と、それ以外（入力やファイルの問題）を分ける。
pub enum Failure {
    Model(anyhow::Error),
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(error)
    }
}

/// クリップ全体を推論し、整列済みの深度（モデル解像度）を順番に `sink` へ渡す。
///
/// `keep_going(確定枚数, 窓番号, 窓数)` は各推論の前に呼び、false なら中止する
/// （戻り値 false）。
pub fn video_depths(
    frames: usize,
    shape: ModelShape,
    model: &mut dyn VideoModel,
    mut read: impl FnMut(usize) -> Result<RgbImage>,
    mut keep_going: impl FnMut(usize, usize, usize) -> Result<bool>,
    mut sink: impl FnMut(usize, &[f32]) -> Result<()>,
) -> std::result::Result<bool, Failure> {
    let plan = window_plan(frames);
    let mut aligner = Aligner::default();
    let mut cache: HashMap<usize, Features> = HashMap::new();
    let mut written = 0;
    let mut emit = |depths: Vec<Vec<f32>>, written: &mut usize| -> Result<()> {
        for depth in depths {
            // 末尾を埋めるために繰り返した分は捨てる。
            if *written < frames {
                sink(*written, &depth)?;
                *written += 1;
            }
        }
        Ok(())
    };
    for (number, ids) in plan.iter().enumerate() {
        for &id in ids {
            if cache.contains_key(&id) {
                continue;
            }
            if !keep_going(written, number, plan.len())? {
                return Ok(false);
            }
            let image = read(id)?;
            let features = model
                .encode(preprocess_video(&image, shape))
                .map_err(Failure::Model)?;
            cache.insert(id, features);
        }
        if !keep_going(written, number, plan.len())? {
            return Ok(false);
        }
        let window: Vec<&Features> = ids.iter().map(|id| &cache[id]).collect();
        let p3 = model.temporal(&window).map_err(Failure::Model)?;
        let mut depths = Vec::with_capacity(WINDOW);
        for (index, features) in window.iter().enumerate() {
            if !keep_going(written, number, plan.len())? {
                return Ok(false);
            }
            let depth = model.decode(&p3, index, features).map_err(Failure::Model)?;
            if depth.len() != shape.pixels() {
                return Err(Failure::Model(anyhow::anyhow!(
                    "モデル出力の画素数が一致しません"
                )));
            }
            depths.push(depth);
        }
        emit(aligner.push(depths), &mut written)?;
        // 次の窓が再利用するフレームの特徴だけを残す。
        cache.retain(|id, _| KEYFRAMES.iter().any(|&k| ids[k] == *id));
    }
    emit(aligner.finish(), &mut written)?;
    Ok(true)
}

fn read_floats(path: &Path) -> Result<Vec<f32>> {
    Ok(std::fs::read(path)?
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// 動画用モードのジョブ全体。`load` は指定装置・形状のモデルを作る。
///
/// GPUで失敗したら CPU で最初からやり直す。解像度が自動なら CPU 向けに決め直すため、
/// 1本のマップに異なる解像度の結果が混ざらない。
pub fn run_video<F>(job: &Job, free_vram: Option<u64>, mut load: F) -> Result<Outcome>
where
    F: FnMut(Device, ModelShape) -> Result<Box<dyn VideoModel>>,
{
    let total = job.spec.frame_count;
    job.prepare()?;
    let (width, height) =
        image::image_dimensions(job.frame_path(0)).context("frame_000000.png を読めません")?;
    let mut device = job.spec.device;
    let mut reason: Option<String> = None;
    loop {
        let resolution = resolve_resolution(job.spec.video_resolution, device, free_vram);
        let shape = model_shape(resolution, width, height);
        let fallback = reason.is_some();
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        // モデルはこの式の中で破棄し、GPUのメモリを解放してから CPU 版を読み込む。
        let attempt = load(device, shape)
            .map_err(Failure::Model)
            .and_then(|mut model| {
                let mut shown = None;
                video_depths(
                    total,
                    shape,
                    model.as_mut(),
                    |index| {
                        let image = job.read_frame(index)?;
                        ensure!(
                            image.dimensions() == (width, height),
                            "input frame size changed at frame_{index:06}.png: {:?} != {:?}",
                            image.dimensions(),
                            (width, height)
                        );
                        Ok(image)
                    },
                    |done, number, windows| {
                        if job.cancelled() {
                            job.progress("cancelled", "cancelled", done, "cancel.flag detected")?;
                            return Ok(false);
                        }
                        if shown != Some(number) {
                            shown = Some(number);
                            let message = if fallback {
                                FALLBACK_NOTICE.to_string()
                            } else {
                                format!("動画用モードで解析中（区間 {}/{windows}）", number + 1)
                            };
                            job.progress("running", "inference", done, &message)?;
                        }
                        Ok(true)
                    },
                    |index, depth| {
                        let mut bytes = Vec::with_capacity(depth.len() * 4);
                        for &value in depth {
                            if value.is_finite() {
                                low = low.min(value);
                                high = high.max(value);
                            }
                            bytes.extend_from_slice(&value.to_le_bytes());
                        }
                        Ok(std::fs::write(job.raw_path(index), bytes)?)
                    },
                )
            });
        match attempt {
            Ok(false) => return Ok(Outcome::Cancelled),
            Ok(true) => {}
            Err(Failure::Model(error)) if device == Device::Gpu => {
                reason = Some(report_fallback(&error));
                device = Device::Cpu;
                job.progress("running", "loading_model", 0, FALLBACK_NOTICE)?;
                continue;
            }
            Err(Failure::Model(error) | Failure::Other(error)) => return Err(error),
        }
        ensure!(low.is_finite(), "model produced no finite depth values");
        let mut histogram = Histogram::new(low, high);
        for index in 0..total {
            histogram.add(&read_floats(&job.raw_path(index))?);
        }
        let (low, high) = (
            histogram.quantile(LOW_QUANTILE),
            histogram.quantile(HIGH_QUANTILE),
        );
        for index in 0..total {
            let depth = resize_aligned(
                &read_floats(&job.raw_path(index))?,
                shape.width as usize,
                shape.height as usize,
                width as usize,
                height as usize,
            );
            let gray = depth
                .iter()
                .flat_map(|&v| [normalize(v, low, high); 3])
                .collect();
            job.save_depth(index, width, height, gray)?;
        }
        let mut extra = serde_json::json!({
            "mode": Mode::Video,
            "resolution": resolution,
            "model_input": [shape.height, shape.width],
        });
        if let Some(free) = free_vram {
            extra["vram_free_mb"] = (free >> 20).into();
        }
        write_result(
            job,
            &RunRecord {
                width,
                height,
                low,
                high,
                device,
                reason: reason.as_deref(),
                extra,
            },
        )?;
        return Ok(Outcome::Completed);
    }
}

/// ONNX Runtime（CPU または DirectML）で動く VDA Small。
pub struct OnnxVideo {
    encoder: Session,
    temporal: Session,
    decoder: Session,
    shape: ModelShape,
}

impl OnnxVideo {
    /// `weights`（vda_s_weights.bin）と同じフォルダーの、形状ごとのグラフを読み込む。
    pub fn load(
        weights: &Path,
        shape: ModelShape,
        device: Device,
        dml_device: Option<i32>,
    ) -> Result<Self> {
        ensure!(weights.is_file(), "model not found: {}", weights.display());
        let folder = weights.parent().context("モデルのフォルダーがありません")?;
        let open = |kind: &str| {
            let path = folder.join(format!(
                "vda_s_{kind}_{}x{}.onnx",
                shape.height, shape.width
            ));
            let gpu = (device == Device::Gpu).then(|| directml(dml_device));
            open_session(&path, gpu)
        };
        // 環境（テレメトリ無効）は open_session が共有のものを使う。
        environment()?;
        Ok(Self {
            encoder: open("enc3")?,
            temporal: open("temporal")?,
            decoder: open("decoder")?,
            shape,
        })
    }
}

fn tensor(shape: Vec<usize>, data: &[f32]) -> Result<TensorRef<'_, f32>> {
    TensorRef::from_array_view((shape, data))
        .map_err(|e| anyhow::anyhow!("入力テンソルを作れません: {e}"))
}

fn blob(value: &DynValue) -> Result<Blob> {
    let (shape, data) = value
        .try_extract_tensor::<f32>()
        .map_err(|e| anyhow::anyhow!("出力を読めません: {e}"))?;
    Ok((shape.iter().map(|&d| d as usize).collect(), data.to_vec()))
}

fn failed(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("推論に失敗しました: {error}")
}

impl VideoModel for OnnxVideo {
    fn encode(&mut self, input: Vec<f32>) -> Result<Features> {
        let shape = vec![1, 3, self.shape.height as usize, self.shape.width as usize];
        let outputs = self
            .encoder
            .run(ort::inputs!["image" => tensor(shape, &input)?])
            .map_err(failed)?;
        Ok(Features {
            r1: blob(&outputs["r1"])?,
            r2: blob(&outputs["r2"])?,
            l3: blob(&outputs["l3"])?,
            l4: blob(&outputs["l4"])?,
        })
    }

    fn temporal(&mut self, window: &[&Features]) -> Result<Blob> {
        let stack = |pick: fn(&Features) -> &Blob| -> Blob {
            let mut shape = pick(window[0]).0.clone();
            shape[0] = window.len();
            let data = window
                .iter()
                .flat_map(|f| pick(f).1.iter().copied())
                .collect();
            (shape, data)
        };
        let l3 = stack(|f| &f.l3);
        let l4 = stack(|f| &f.l4);
        let outputs = self
            .temporal
            .run(ort::inputs![
                "l3" => tensor(l3.0, &l3.1)?,
                "l4" => tensor(l4.0, &l4.1)?
            ])
            .map_err(failed)?;
        blob(&outputs["p3"])
    }

    fn decode(&mut self, p3: &Blob, index: usize, features: &Features) -> Result<Vec<f32>> {
        let length = p3.1.len() / WINDOW;
        let mut shape = p3.0.clone();
        shape[0] = 1;
        let outputs = self
            .decoder
            .run(ort::inputs![
                "p3" => tensor(shape, &p3.1[index * length..(index + 1) * length])?,
                "r2" => tensor(features.r2.0.clone(), &features.r2.1)?,
                "r1" => tensor(features.r1.0.clone(), &features.r1.1)?
            ])
            .map_err(failed)?;
        Ok(blob(&outputs["depth"])?.1)
    }
}
