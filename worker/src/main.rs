//! `depth_map_worker --job <job.json>`
//! 終了コード: 0=完了, 2=中止, 1=異常（理由は progress.json の message と標準エラー）。
use depth_map_worker::{EXIT_CANCELLED, EXIT_ERROR, EXIT_OK, Job, OnnxDepth, Outcome, run};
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
        .and_then(|()| OnnxDepth::load(&job.spec.model_path))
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
