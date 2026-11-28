//! 検証ビルド専用: 1フレーム取得の実機プローブ（計画 P0）。
//!
//! `rendering_object_video` / `rendering_scene_video` を呼ぶスレッドを変えて1回だけ要求し、
//! 「呼出し前・関数の戻り・callback到着」の時刻とスレッドIDを `probe_log.jsonl` に追記する。
//! 呼び出しが戻らない場合も記録が残るよう、要求は使い捨てスレッドで行い、待つ側はタイムアウトする。
use crate::host::Target;
use crate::plugin::{EDIT, RENDERS};
use anyhow::{Result, bail};
use aviutl2::generic::RenderingSceneVideo;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}
fn tid() -> u32 {
    unsafe { GetCurrentThreadId() }
}

struct Log {
    path: PathBuf,
    mode: String,
    start: Instant,
}
impl Log {
    fn write(&self, event: &str, extra: serde_json::Value) {
        let line = serde_json::json!({
            "mode": self.mode,
            "event": event,
            "ms": self.start.elapsed().as_millis() as u64,
            "tid": tid(),
            "extra": extra,
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// mode = `{obj|scene}_{thread|edit}`。
/// - thread: 使い捨てのstdスレッドから直接要求 → 2026-11-18 実機で本体がアクセス違反(0xc0000005)で終了
/// - edit: `call_edit_section` のcallback内（メインスレッド）から要求 → 1msで戻り、数msでcallback到着
pub fn probe(mode: &str, target: &Target, directory: &Path) -> Result<String> {
    let Some((kind, context)) = mode.split_once('_') else {
        bail!("probe:{{obj|scene}}_{{thread|edit}}");
    };
    let (kind, context) = (kind.to_string(), context.to_string());
    if !matches!(kind.as_str(), "obj" | "scene") || !matches!(context.as_str(), "thread" | "edit") {
        bail!("unknown probe mode: {mode}");
    }
    let log = std::sync::Arc::new(Log {
        path: directory.join("probe_log.jsonl"),
        mode: mode.to_string(),
        start: Instant::now(),
    });
    let object = target.object;
    let frame: u32 = target.source.start.try_into()?;
    let apply = target.source.apply_effects;
    log.write(
        "begin",
        serde_json::json!({"frame": frame, "apply_effects": apply, "name": target.source.name}),
    );

    let (done_tx, done_rx) = mpsc::channel::<serde_json::Value>();
    let (ret_tx, ret_rx) = mpsc::channel::<serde_json::Value>();

    // 要求本体。どのスレッドで実行されたかを戻り値に含める。
    let request = {
        let log = log.clone();
        move || -> serde_json::Value {
            let caller = tid();
            log.write("call", serde_json::json!({}));
            let cb_log = log.clone();
            // callback と一緒に破棄されるまで未完了として数える（終了時に待つ）。
            let pending = RENDERS.start();
            let callback = move |video: RenderingSceneVideo<'_>| {
                let _pending = &pending;
                let alpha = video
                    .buffer
                    .iter()
                    .skip(3)
                    .step_by(4)
                    .filter(|a| **a > 0)
                    .count();
                let value = serde_json::json!({
                    "w": video.width, "h": video.height, "pitch": video.pitch,
                    "bytes": video.buffer.len(), "alpha_nonzero": alpha,
                });
                cb_log.write("callback", value.clone());
                let _ = done_tx.send(serde_json::json!({"cb_tid": tid(), "image": value}));
            };
            let result = if kind == "obj" {
                EDIT.rendering_object_video(object, frame, apply, callback)
            } else {
                EDIT.rendering_scene_video(frame, callback)
            };
            let value = serde_json::json!({"caller_tid": caller, "ok": result.is_ok(),
                "error": result.err().map(|e| e.to_string())});
            log.write("returned", value.clone());
            value
        }
    };

    match context.as_str() {
        "thread" => {
            std::thread::spawn(move || {
                let _ = ret_tx.send(request());
            });
        }
        "edit" => {
            std::thread::spawn(move || {
                let value = EDIT
                    .call_edit_section(move |_section| request())
                    .unwrap_or_else(|e| serde_json::json!({"edit_section_error": e.to_string()}));
                let _ = ret_tx.send(value);
            });
        }
        _ => unreachable!(),
    }

    let returned = match ret_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(value) => value,
        Err(_) => {
            log.write("return_timeout", serde_json::json!({}));
            serde_json::json!("timeout(15s)")
        }
    };
    let callback = match done_rx.recv_timeout(Duration::from_secs(30)) {
        Ok(value) => value,
        Err(_) => {
            log.write("callback_timeout", serde_json::json!({}));
            serde_json::json!("timeout(30s)")
        }
    };
    let summary =
        serde_json::json!({"probe_tid": tid(), "returned": returned, "callback": callback});
    log.write("end", summary.clone());
    Ok(summary.to_string())
}
