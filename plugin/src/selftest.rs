//! 検証ビルド専用の自動操作。配布物には `selftest` feature を付けない。
use crate::gui::DepthApp;
use crate::host;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StepResult {
    pub step: String,
    pub ok: bool,
    pub detail: String,
    #[serde(default)]
    pub waited_frames: u32,
}

#[derive(Debug, Default)]
pub struct Runner {
    pub steps: Vec<String>,
    pub index: usize,
    pub results: Vec<StepResult>,
    pub finished: bool,
    wait: u32,
}

impl Runner {
    pub fn load(directory: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(directory.join("selftest_plan.json")).ok()?;
        let plan: Plan = serde_json::from_str(&text).ok()?;
        Some(Self {
            steps: plan.steps,
            ..Self::default()
        })
    }

    /// 1フレームに1手だけ進める。UIスレッド上で呼ぶこと。
    pub fn advance(&mut self, app: &mut DepthApp, directory: &Path) {
        if self.finished {
            return;
        }
        let Some(step) = self.steps.get(self.index).cloned() else {
            self.finished = true;
            self.write(directory);
            return;
        };

        // 待機系は条件が満たされるまで同じ手を繰り返す。
        if let Some(rest) = step.strip_prefix("wait_idle:") {
            let limit: u32 = rest.parse().unwrap_or(900);
            if app.busy() && self.wait < limit {
                self.wait += 1;
                return;
            }
            let busy = app.busy();
            self.push(StepResult {
                step,
                ok: !busy,
                detail: if busy {
                    format!("解析が{limit}フレーム以内に終わりませんでした")
                } else {
                    format!("{}フレーム待機して完了", self.wait)
                },
                waited_frames: self.wait,
            });
            return;
        }
        if let Some(rest) = step.strip_prefix("wait_ticks:") {
            // 起動引数で開いたプロジェクトの読み込み完了など、条件を取れない待機用（1tick=150ms）。
            let limit: u32 = rest.parse().unwrap_or(20);
            if self.wait < limit {
                self.wait += 1;
                return;
            }
            self.push(StepResult {
                step,
                ok: true,
                detail: format!("{limit}tick待機"),
                waited_frames: limit,
            });
            return;
        }
        if let Some(rest) = step.strip_prefix("wait_object:") {
            const LIMIT: u32 = 600;
            let ready = rest
                .split_once(',')
                .and_then(|(left, right)| {
                    Some((
                        left.trim().parse::<usize>().ok()?,
                        right.trim().parse::<usize>().ok()?,
                    ))
                })
                .is_some_and(|(layer, frame)| app.has_object(layer, frame));
            if !ready && self.wait < LIMIT {
                self.wait += 1;
                return;
            }
            self.push(StepResult {
                step,
                ok: ready,
                detail: format!("{}フレーム待機して対象確認: {ready}", self.wait),
                waited_frames: self.wait,
            });
            return;
        }

        let outcome = if let Some(rest) = step.strip_prefix("add_media:") {
            let (path, length) = match rest.split_once("|len=") {
                Some((path, len)) => (path, len.trim().parse::<usize>().ok()),
                None => (rest, None),
            };
            host::add_media(path, 0, 0, length)
                .map(|frame| format!("media placed at frame {frame}"))
        } else if let Some(job_directory) = step.strip_prefix("place_from:") {
            place_from(Path::new(job_directory), app.output_layer())
        } else if let Some(rest) = step.strip_prefix("set_item:") {
            // set_item:レイヤー,フレーム,効果名,項目名,値（0始まりレイヤー）
            let parts: Vec<&str> = rest.splitn(5, ',').collect();
            (|| -> anyhow::Result<String> {
                anyhow::ensure!(parts.len() == 5, "set_item:L,F,効果,項目,値");
                let before = host::set_item(
                    parts[0].trim().parse()?,
                    parts[1].trim().parse()?,
                    parts[2],
                    parts[3],
                    parts[4],
                )?;
                Ok(format!("changed (before={before})"))
            })()
        } else if let Some(path) = step.strip_prefix("save_project:") {
            crate::plugin::EDIT
                .save_project_file(Path::new(path))
                .map(|()| format!("saved {path}"))
                .map_err(anyhow::Error::from)
        } else if let Some(path) = step.strip_prefix("open_project:") {
            crate::plugin::EDIT
                .open_project_file(Path::new(path), false)
                .map(|()| format!("opened {path}"))
                .map_err(anyhow::Error::from)
        } else if step == "status" {
            Ok(app.summary())
        } else if let Some(mode) = step.strip_prefix("probe:") {
            match app.target() {
                Some(target) => crate::probe::probe(mode, &target.clone(), directory),
                None => Err(anyhow::anyhow!(
                    "probe の前に target_at で対象を決めてください"
                )),
            }
        } else if step == "dump" {
            host::dump_objects()
                .and_then(|value| Ok(serde_json::to_vec_pretty(&value)?))
                .and_then(|text| {
                    std::fs::create_dir_all(directory)?;
                    std::fs::write(directory.join("selftest_objects.json"), text)?;
                    Ok("objects dumped".to_string())
                })
        } else {
            app.run_step(&step)
        };
        self.push(match outcome {
            Ok(detail) => StepResult {
                step,
                ok: true,
                detail,
                waited_frames: 0,
            },
            Err(error) => StepResult {
                step,
                ok: false,
                detail: format!("{error:#}"),
                waited_frames: 0,
            },
        });
    }

    fn push(&mut self, result: StepResult) {
        self.results.push(result);
        self.index += 1;
        self.wait = 0;
        if self.index >= self.steps.len() {
            self.finished = true;
        }
    }

    pub fn write(&self, directory: &Path) {
        let value = serde_json::json!({"finished": self.finished, "steps": self.results});
        if let Ok(text) = serde_json::to_vec_pretty(&value) {
            let _ = std::fs::create_dir_all(directory);
            let _ = std::fs::write(directory.join("selftest_result.json"), text);
        }
    }
}

/// 保存済みジョブ（job.json + result.json）からマップを配置する。検証用。
fn place_from(directory: &Path, layer: usize) -> anyhow::Result<String> {
    use anyhow::Context;
    let job: crate::job::JobSpec =
        serde_json::from_str(&std::fs::read_to_string(directory.join("job.json"))?)
            .context("job.json を読めません")?;
    let result: crate::job::WorkerResult =
        serde_json::from_str(&std::fs::read_to_string(directory.join("result.json"))?)
            .context("result.json を読めません")?;
    let source: crate::core::SourceSnapshot = serde_json::from_str(&job.source_snapshot)?;
    let map = crate::job::SavedMap {
        source,
        job,
        job_dir: directory.to_path_buf(),
        result,
        placed_layer: None,
    };
    host::place_map(&map, layer)?;
    Ok(format!("saved map placed on layer {layer}"))
}

/// 検証ビルド専用: 本番と同じ共有状態を操作する。ジョブの進行は本番の駆動スレッド
/// （plugin::register で起動）に任せ、ここでは手順を投入して結果を待つだけにする。
pub fn spawn(
    directory: std::path::PathBuf,
    app: std::sync::Arc<std::sync::Mutex<crate::gui::DepthApp>>,
) {
    std::thread::spawn(move || {
        use std::sync::atomic::Ordering;
        use std::time::Duration;
        let mut runner = loop {
            if crate::plugin::SHUTDOWN.load(Ordering::SeqCst) {
                return;
            }
            if let Some(runner) = Runner::load(&directory) {
                break runner;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let started = std::time::Instant::now();
        while !runner.finished {
            if crate::plugin::SHUTDOWN.load(Ordering::SeqCst) {
                return;
            }
            if crate::plugin::EDIT.is_ready()
                && let Ok(mut app) = app.lock()
            {
                // どこまで進んだかを残す。固まった位置を後から特定するため。
                let alive = serde_json::json!({
                    "step": runner.steps.get(runner.index),
                    "busy": app.busy(),
                    "status": app.status_text(),
                    "elapsed_seconds": started.elapsed().as_secs(),
                });
                let _ = std::fs::write(directory.join("selftest_alive.json"), alive.to_string());
                runner.advance(&mut app, &directory);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        runner.write(&directory);
    });
}
