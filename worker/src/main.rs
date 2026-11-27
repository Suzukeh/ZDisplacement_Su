//! `depth_map_worker --job <job.json>`
//! 終了コード: 0=完了, 2=中止, 1=異常（理由は progress.json の message と標準エラー）。
use depth_map_worker::{
    DML_DEVICE_ENV, EXIT_CANCELLED, EXIT_ERROR, EXIT_OK, FallbackModel, Job, Outcome, load_onnx,
    run,
};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let job_path = match (args.next().as_deref(), args.next()) {
        (Some("--job"), Some(path)) => PathBuf::from(path),
        _ => {
            eprintln!("usage: depth_map_worker --job <job.json>");
            std::process::exit(EXIT_ERROR);
        }
    };
    let job = match Job::load(&job_path) {
        Ok(job) => job,
        Err(error) => {
            // job.json が壊れていても、同じフォルダーへ理由を残してUIに渡す。
            if let Some(directory) = job_path.parent() {
                let value = serde_json::json!({"status": "error", "stage": "error",
                    "completed_frames": 0, "total_frames": 0, "message": format!("{error:#}")});
                let _ = depth_map_worker::write_atomic(
                    &directory.join("progress.json"),
                    value.to_string().as_bytes(),
                    std::time::Duration::from_secs(5),
                );
            }
            eprintln!("depth worker: {error:#}");
            std::process::exit(EXIT_ERROR);
        }
    };
    let result = job
        .progress("running", "loading_model", 0, "")
        .and_then(|()| {
            // 通常は未設定。数値でない指定は無視する。
            let dml_device = std::env::var(DML_DEVICE_ENV)
                .ok()
                .and_then(|value| value.trim().parse().ok());
            let model_path = job.spec.model_path.clone();
            FallbackModel::new(job.spec.device, move |device| {
                load_onnx(&model_path, device, dml_device)
            })
        })
        .and_then(|mut model| run(&job, &mut model));
    match result {
        Ok(Outcome::Completed) => std::process::exit(EXIT_OK),
        Ok(Outcome::Cancelled) => std::process::exit(EXIT_CANCELLED),
        Err(error) => {
            let _ = job.progress("error", "error", 0, &format!("{error:#}"));
            eprintln!("depth worker: {error:#}");
            std::process::exit(EXIT_ERROR);
        }
    }
}
