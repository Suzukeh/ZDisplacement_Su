//! ワーカーとのJSON契約。ホストに依存しない。
use crate::core::SourceSnapshot;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 推論に使う装置。指定が無い設定・ジョブ・結果は CPU（v1.0.0 の挙動）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    #[default]
    Cpu,
    /// DirectML（DirectX 12 対応GPU）。使えなければ解析はエラーになる（CPUへは切り替えない）。
    Gpu,
}

/// GPUの初期化・推論に失敗して解析を止めた場合の、progress.json の stage。
pub const GPU_FAILED_STAGE: &str = "gpu_failed";

/// progress.json が GPU の失敗を示すなら、CPUでの再実行を勧める案内文を返す。
pub fn gpu_failure_guide(progress: &str) -> Option<String> {
    /// 案内の続きが読めるように、原因はこの文字数までにする（全文は worker_stderr.log）。
    const REASON_CHARS: usize = 160;
    let value: serde_json::Value = serde_json::from_str(progress).ok()?;
    if value["status"] != "error" || value["stage"] != GPU_FAILED_STAGE {
        return None;
    }
    let message = value["message"].as_str().unwrap_or_default();
    let mut reason = message.split_whitespace().collect::<Vec<_>>().join(" ");
    // ONNX Runtime のWindowsのエラーは「ビルド元のパス!アドレス: … tid(xxx) コード 説明」の形。
    // 先頭の「何に失敗したか」と、tid より後ろだけを残す。
    if let Some((what, rest)) = reason.split_once(": ")
        && let Some((_, thread)) = rest.split_once(" tid(")
        && let Some((_, detail)) = thread.split_once(") ")
    {
        reason = format!("{what}: {detail}");
    }
    if reason.is_empty() {
        reason = "原因を取得できません".into();
    } else if reason.chars().count() > REASON_CHARS {
        reason = reason.chars().take(REASON_CHARS).chain(['…']).collect();
    }
    Some(format!(
        "GPUでの解析に失敗しました（{reason}）。「CPUで再実行」を押すか、\
         「実行環境と保存先」の「解析に使う装置」を CPU に切り替えて、もう一度『解析して保存』を実行してください"
    ))
}

/// 解析モード。指定が無い設定・ジョブ・結果は標準（v1.0.x の挙動）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Depth Anything V2 Small（1枚ずつ推論）。
    #[default]
    Standard,
    /// Video Depth Anything Small（32枚の窓でまとめて推論し、ちらつきを軽減する）。
    Video,
}

/// 動画用モードの解像度。結果には自動を解決した値（standard / high）を記録する。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoResolution {
    #[default]
    Auto,
    /// 294×518（縦長は518×294）。
    Standard,
    /// 518×924（縦長は924×518）。
    High,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSpec {
    pub version: u32,
    pub job_id: String,
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,
    pub frame_count: usize,
    pub fps_num: u32,
    pub fps_den: u32,
    pub source_start_frame: usize,
    pub source_snapshot: String,
    pub source_hash: String,
    pub model_path: PathBuf,
    /// 任意項目。無ければ CPU（契約v1の後方互換）。
    #[serde(default)]
    pub device: Device,
    /// 任意項目。無ければ標準モード。
    #[serde(default)]
    pub mode: Mode,
    /// 任意項目。動画用モードでだけ使う。
    #[serde(default)]
    pub video_resolution: VideoResolution,
}

impl JobSpec {
    pub fn new(source: &SourceSnapshot, job_dir: &Path, model_path: PathBuf) -> Result<Self> {
        ensure!(source.end >= source.start, "解析区間が不正です");
        ensure!(source.fps_num > 0 && source.fps_den > 0, "FPSが不正です");
        ensure!(
            job_dir.is_absolute(),
            "保存場所は絶対パスで指定してください"
        );
        let source_snapshot = serde_json::to_string(source)?;
        let source_hash = format!("{:x}", Sha256::digest(source_snapshot.as_bytes()));
        Ok(Self {
            version: 1,
            job_id: job_dir
                .file_name()
                .context("ジョブ名がありません")?
                .to_string_lossy()
                .into(),
            input_dir: job_dir.join("input"),
            output_dir: job_dir.join("depth"),
            frame_count: source
                .end
                .checked_sub(source.start)
                .and_then(|v| v.checked_add(1))
                .context("区間が長すぎます")?,
            fps_num: source.fps_num,
            fps_den: source.fps_den,
            source_start_frame: source.start,
            source_snapshot,
            source_hash,
            model_path,
            device: Device::default(),
            mode: Mode::default(),
            video_resolution: VideoResolution::default(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerResult {
    pub version: u32,
    pub status: String,
    pub output_dir: PathBuf,
    pub frame_count: usize,
    pub fps_num: u32,
    pub fps_den: u32,
    pub width: u32,
    pub height: u32,
    pub source_hash: String,
    pub model_sha256: String,
    /// 推論に実際に使った装置。
    #[serde(default)]
    pub device_used: Device,
    /// 使った解析モード。
    #[serde(default)]
    pub mode: Mode,
    /// 動画用モードで実際に使った解像度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<VideoResolution>,
}

impl WorkerResult {
    /// 状態表示用の、使った装置の説明。
    pub fn device_note(&self) -> &'static str {
        match self.device_used {
            Device::Gpu => "GPU（DirectML）で解析",
            Device::Cpu => "CPUで解析",
        }
    }

    /// 状態表示用の、モード（動画用のみ）と使った装置の説明。
    pub fn summary_note(&self) -> String {
        let device = self.device_note();
        match (self.mode, self.resolution) {
            (Mode::Standard, _) => device.to_string(),
            (Mode::Video, Some(VideoResolution::High)) => format!("動画用・高精細、{device}"),
            (Mode::Video, _) => format!("動画用・標準解像度、{device}"),
        }
    }

    pub fn validate(&self, job: &JobSpec, check_files: bool) -> Result<()> {
        ensure!(
            self.version == 1 && self.status == "completed",
            "解析が完了していません"
        );
        ensure!(
            self.frame_count == job.frame_count && self.frame_count > 0,
            "解析結果のフレーム数が一致しません"
        );
        ensure!(
            self.output_dir == job.output_dir,
            "解析結果の保存先が一致しません"
        );
        ensure!(
            self.fps_num == job.fps_num && self.fps_den == job.fps_den,
            "解析結果のFPSが一致しません"
        );
        ensure!(
            self.source_hash == job.source_hash,
            "解析元の識別情報が一致しません"
        );
        ensure!(
            self.width > 0 && self.height > 0,
            "解析画像のサイズが不正です"
        );
        ensure!(
            self.model_sha256.len() == 64
                && self.model_sha256.bytes().all(|c| c.is_ascii_hexdigit()),
            "モデルの識別情報が不正です"
        );
        if check_files {
            for index in 0..self.frame_count {
                ensure!(
                    self.output_dir
                        .join(format!("depth_{index:06}.png"))
                        .is_file(),
                    "深度マップのフレーム{index}がありません"
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedMap {
    pub source: SourceSnapshot,
    pub job: JobSpec,
    pub job_dir: PathBuf,
    pub result: WorkerResult,
    pub placed_layer: Option<usize>,
}

/// 既定のモデルファイル名（Depth Anything V2 Small の ONNX 版）。
pub const DEFAULT_MODEL_FILE: &str = "depth-anything-v2-small.onnx";
/// 動画用モードの重みファイル（プラグインの `models/` からの相対パス）。
/// 同じフォルダーに形状ごとの ONNX グラフ（3分割）を置く。
pub const VIDEO_MODEL_FILE: &str = "vda/vda_s_weights.bin";
/// 推論ワーカーの実行ファイル名。プラグインと同じフォルダーに置く。
pub const WORKER_FILE: &str = "depth_map_worker.exe";

/// ユーザー別の書き込み可能領域（`%LOCALAPPDATA%\DepthMap_Su`）。
pub fn data_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("DepthMap_Su")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 空のときはプラグインと同じフォルダーの `depth_map_worker.exe` を使う。
    pub worker: PathBuf,
    pub model: PathBuf,
    pub cache_root: PathBuf,
    pub apply_effects: bool,
    pub output_layer: usize,
    pub device: Device,
    pub mode: Mode,
    pub video_resolution: VideoResolution,
    /// 動画用モードの重みファイル。空か存在しないときは同梱のものを使う。
    pub video_model: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            worker: PathBuf::new(),
            model: data_root().join("models").join(DEFAULT_MODEL_FILE),
            cache_root: data_root().join("maps"),
            apply_effects: true,
            output_layer: 2,
            device: Device::Cpu,
            mode: Mode::Standard,
            video_resolution: VideoResolution::Auto,
            video_model: data_root().join("models").join(VIDEO_MODEL_FILE),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.worker.is_file(),
            "推論ワーカー（depth_map_worker.exe）が見つかりません: {}",
            self.worker.display()
        );
        ensure!(
            self.selected_model().is_file(),
            "{}が見つかりません。READMEの手順で配置してください: {}",
            match self.mode {
                Mode::Standard => "ONNXモデル",
                Mode::Video => "動画用モードのモデル",
            },
            self.selected_model().display()
        );
        ensure!(
            self.cache_root.is_absolute(),
            "保存場所は絶対パスで指定してください"
        );
        ensure!(
            self.output_layer > 0,
            "配置レイヤーは1以上で指定してください"
        );
        Ok(())
    }

    /// 選択中のモードで job.json の model_path に入れるファイル。
    pub fn selected_model(&self) -> &Path {
        match self.mode {
            Mode::Standard => &self.model,
            Mode::Video => &self.video_model,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectData {
    pub version: u32,
    pub maps: Vec<SavedMap>,
}
impl Default for ProjectData {
    fn default() -> Self {
        Self {
            version: 1,
            maps: Vec::new(),
        }
    }
}
impl ProjectData {
    pub fn parse(text: &str) -> Result<Self> {
        let value: Self = serde_json::from_str(text)?;
        ensure!(value.version == 1, "未対応のプロジェクトデータ版です");
        Ok(value)
    }
}

/// 配置するマップの設定値。保存フォルダーは [`folder_value`] で整える。
pub fn map_items(map: &SavedMap) -> Result<Vec<(&'static str, String)>> {
    map.result.validate(&map.job, true)?;
    Ok(vec![
        ("保存フォルダー", folder_value(&map.result.output_dir)?),
        ("解析FPS", fps_value(map.result.fps_num, map.result.fps_den)),
        ("解析フレーム数", map.result.frame_count.to_string()),
        ("再生速度[%]", "100".into()),
        ("開始位置[秒]", "0".into()),
    ])
}

/// obj2 の「保存フォルダー」に入れる値。AviUtl2 の画像読み込みは `/` と `\` が混在した
/// パスで失敗する（0x8007007B、2026-11-20 実機）ため `\` にそろえる。
/// 改行を含む値は設定行を壊すので拒否する。
pub fn folder_value(path: &Path) -> Result<String> {
    let folder = path.to_string_lossy().replace('/', "\\");
    ensure!(
        !folder.contains(['\r', '\n']),
        "保存先のパスに改行が含まれています"
    );
    Ok(folder)
}

/// 解析FPSは分数のまま渡す。小数へ丸めると長時間・29.97fpsで1フレームずれる。
fn fps_value(numerator: u32, denominator: u32) -> String {
    if denominator == 1 {
        numerator.to_string()
    } else {
        format!("{numerator}/{denominator}")
    }
}

/// `n` または `n/d` 形式の数値を比較用に変換する。
pub fn as_number(text: &str) -> Option<f64> {
    let text = text.trim().trim_matches('"');
    match text.split_once('/') {
        Some((numerator, denominator)) => {
            let numerator: f64 = numerator.trim().parse().ok()?;
            let denominator: f64 = denominator.trim().parse().ok()?;
            (denominator != 0.0).then(|| numerator / denominator)
        }
        None => text.parse().ok(),
    }
}

pub fn packed_rgba(buffer: &[u8], width: u32, height: u32, pitch: u32) -> Result<Vec<u8>> {
    let row = (width as usize)
        .checked_mul(4)
        .context("画像幅が不正です")?;
    let size = (pitch as usize)
        .checked_mul(height as usize)
        .context("画像サイズが不正です")?;
    ensure!(
        width > 0 && height > 0 && pitch as usize >= row && buffer.len() >= size,
        "画像バッファが不正です"
    );
    let mut result = Vec::with_capacity(
        row.checked_mul(height as usize)
            .context("画像が大きすぎます")?,
    );
    for y in 0..height as usize {
        result.extend_from_slice(&buffer[y * pitch as usize..y * pitch as usize + row]);
    }
    Ok(result)
}
