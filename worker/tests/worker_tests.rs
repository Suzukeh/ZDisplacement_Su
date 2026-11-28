use depth_map_worker::*;
use image::{ImageBuffer, Luma, RgbImage};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 入力の赤成分に `scale` を掛けた値を深度とする偽モデル。推論エンジン無しで契約を検証する。
struct FakeModel {
    scale: f32,
    calls: usize,
}
impl DepthModel for FakeModel {
    fn infer(&mut self, image: &RgbImage) -> anyhow::Result<ImageBuffer<Luma<f32>, Vec<f32>>> {
        self.calls += 1;
        Ok(ImageBuffer::from_fn(
            image.width(),
            image.height(),
            |x, y| Luma([image.get_pixel(x, y)[0] as f32 * self.scale]),
        ))
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("depth_worker_test_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 2フレームのジョブを作る。フレーム0は赤=0〜99、フレーム1は赤=100〜199。
fn make_job(root: &Path, frames: usize, edit: impl FnOnce(&mut serde_json::Value)) -> PathBuf {
    let job_dir = root.join("job");
    let input = job_dir.join("input");
    std::fs::create_dir_all(&input).unwrap();
    for index in 0..frames {
        let image = RgbImage::from_fn(100, 10, |x, _| {
            image::Rgb([(x + 100 * index as u32) as u8, 0, 0])
        });
        image
            .save(input.join(format!("frame_{index:06}.png")))
            .unwrap();
    }
    let model = root.join("model.onnx");
    std::fs::write(&model, b"fake model bytes").unwrap();
    let mut value = serde_json::json!({
        "version": 1, "job_id": "unit", "input_dir": input, "output_dir": job_dir.join("depth"),
        "frame_count": frames, "fps_num": 30000, "fps_den": 1001, "source_start_frame": 0,
        "source_snapshot": "test", "source_hash": "abc", "model_path": model,
    });
    edit(&mut value);
    let path = job_dir.join("job.json");
    std::fs::write(&path, value.to_string()).unwrap();
    path
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn completes_with_shared_normalization() {
    let root = temp_dir("complete");
    let job = Job::load(&make_job(&root, 2, |_| {})).unwrap();
    let mut model = FakeModel {
        scale: 1.0,
        calls: 0,
    };
    assert_eq!(run(&job, &mut model).unwrap(), Outcome::Completed);
    assert_eq!(model.calls, 2);

    let result = read_json(&job.directory.join("result.json"));
    assert_eq!(result["status"], "completed");
    assert_eq!(result["frame_count"], 2);
    assert_eq!(
        (result["width"].as_u64(), result["height"].as_u64()),
        (Some(100), Some(10))
    );
    assert_eq!(
        (result["fps_num"].as_u64(), result["fps_den"].as_u64()),
        (Some(30000), Some(1001))
    );
    assert_eq!(result["source_hash"], "abc");
    assert_eq!(result["model_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(
        read_json(&job.directory.join("progress.json"))["status"],
        "completed"
    );

    // 共通の範囲で正規化：フレーム0は暗い側、フレーム1は明るい側に寄る。
    let first = image::open(job.spec.output_dir.join("depth_000000.png"))
        .unwrap()
        .to_rgb8();
    let second = image::open(job.spec.output_dir.join("depth_000001.png"))
        .unwrap()
        .to_rgb8();
    assert_eq!(first.get_pixel(0, 0)[0], 0);
    assert_eq!(second.get_pixel(99, 0)[0], 255);
    assert!(first.get_pixel(99, 0)[0] < 130 && second.get_pixel(0, 0)[0] > 125);
    // 一時ファイルは残さない。
    assert!(!job.directory.join("raw").exists());
}

#[test]
fn cancel_flag_stops_without_result() {
    let root = temp_dir("cancel");
    let job = Job::load(&make_job(&root, 2, |_| {})).unwrap();
    std::fs::write(job.directory.join("cancel.flag"), b"cancel").unwrap();
    let mut model = FakeModel {
        scale: 1.0,
        calls: 0,
    };
    assert_eq!(run(&job, &mut model).unwrap(), Outcome::Cancelled);
    assert_eq!(model.calls, 0);
    assert_eq!(
        read_json(&job.directory.join("progress.json"))["status"],
        "cancelled"
    );
    assert!(!job.directory.join("result.json").exists());
}

#[test]
fn rejects_invalid_jobs() {
    let root = temp_dir("invalid");
    type Edit = Box<dyn FnOnce(&mut serde_json::Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("version", Box::new(|v| v["version"] = 2.into())),
        ("frame_count", Box::new(|v| v["frame_count"] = 0.into())),
        ("fps", Box::new(|v| v["fps_den"] = 0.into())),
        (
            "absolute",
            Box::new(|v| v["model_path"] = "relative.onnx".into()),
        ),
    ];
    for (name, edit) in cases {
        let _ = std::fs::remove_dir_all(root.join("job"));
        let error = Job::load(&make_job(&root, 1, edit)).err();
        assert!(error.is_some(), "{name} should be rejected");
    }
}

#[test]
fn missing_frame_and_size_change_are_errors() {
    let root = temp_dir("frames");
    let job = Job::load(&make_job(&root, 2, |v| v["frame_count"] = 3.into())).unwrap();
    let error = run(
        &job,
        &mut FakeModel {
            scale: 1.0,
            calls: 0,
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("frame_000002.png"));

    let root = temp_dir("size");
    let path = make_job(&root, 2, |_| {});
    RgbImage::new(50, 10)
        .save(path.parent().unwrap().join("input/frame_000001.png"))
        .unwrap();
    let job = Job::load(&path).unwrap();
    let error = run(
        &job,
        &mut FakeModel {
            scale: 1.0,
            calls: 0,
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("size changed"));
}

#[test]
fn atomic_write_waits_for_reader_without_delete_share() {
    use std::os::windows::fs::OpenOptionsExt;
    let root = temp_dir("atomic");
    let target = root.join("progress.json");
    std::fs::write(&target, b"old").unwrap();
    // FILE_SHARE_DELETE 無しで開いた読み手（古いプラグイン相当）を200msだけ保持する。
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(&target)
        .unwrap();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(reader);
    });
    write_atomic(&target, b"new", Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert!(
        std::fs::read_dir(&root).unwrap().all(|e| !e
            .unwrap()
            .path()
            .to_string_lossy()
            .ends_with(".tmp"))
    );
}

#[test]
fn normalize_handles_flat_and_non_finite() {
    assert_eq!(normalize(5.0, 5.0, 5.0), 0);
    assert_eq!(normalize(f32::NAN, 0.0, 1.0), 0);
    assert_eq!(normalize(2.0, 0.0, 1.0), 255);
    assert_eq!(normalize(0.5, 0.0, 1.0), 127);
}

/// 実モデルでの推論。`DEPTH_MAP_MODEL` にONNXファイルのパスを指定したときだけ走る。
#[test]
fn real_model_produces_spatial_depth() {
    let Some(path) = std::env::var_os("DEPTH_MAP_MODEL") else {
        eprintln!("DEPTH_MAP_MODEL 未指定のため省略");
        return;
    };
    let mut model = OnnxDepth::load(Path::new(&path)).unwrap();
    // 上が遠い空、下が手前の地面に見える縦グラデーション。
    let image = RgbImage::from_fn(320, 180, |_, y| {
        let v = (y * 255 / 179) as u8;
        image::Rgb([v, 255 - v, 128])
    });
    let depth = model.infer(&image).unwrap();
    assert_eq!(depth.dimensions(), (320, 180));
    let (low, high) = depth
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    assert!(high - low > 1e-3, "depth is flat: {low}..{high}");
}

/// 深度値は0〜1に収まらない（モデル出力は2〜5程度）。縮小・拡大で値を丸めないこと。
#[test]
fn postprocess_keeps_values_outside_unit_range() {
    let flat = postprocess(vec![3.5; 6 * 4], 6, 4, 13, 9).unwrap();
    assert!(
        flat.iter().all(|v| (v - 3.5).abs() < 1e-4),
        "constant must stay 3.5"
    );
    // 横方向の線形な傾き（2〜7）は、縮小しても端から端まで増え続ける。
    let ramp: Vec<f32> = (0..8 * 8)
        .map(|i| 2.0 + (i % 8) as f32 * 5.0 / 7.0)
        .collect();
    let small = postprocess(ramp, 8, 8, 5, 3).unwrap();
    let row: Vec<f32> = (0..5).map(|x| small.get_pixel(x, 1)[0]).collect();
    assert!(row.windows(2).all(|w| w[1] > w[0]), "{row:?}");
    assert!(row[0] > 1.9 && row[4] < 7.1 && row[4] > 5.0, "{row:?}");
}

/// `fail_at` 回目の推論で失敗する偽モデル（GPU側の失敗を再現する）。
struct FailingModel {
    inner: FakeModel,
    fail_at: usize,
}
impl DepthModel for FailingModel {
    fn infer(&mut self, image: &RgbImage) -> anyhow::Result<ImageBuffer<Luma<f32>, Vec<f32>>> {
        if self.inner.calls + 1 >= self.fail_at {
            anyhow::bail!("device removed");
        }
        self.inner.infer(image)
    }
}

fn fake() -> FakeModel {
    FakeModel {
        scale: 1.0,
        calls: 0,
    }
}

#[test]
fn job_device_defaults_to_cpu_and_rejects_unknown_values() {
    let root = temp_dir("device");
    let job = Job::load(&make_job(&root, 1, |_| {})).unwrap();
    assert_eq!(job.spec.device, Device::Cpu);
    let path = make_job(&root, 1, |v| v["device"] = "gpu".into());
    assert_eq!(Job::load(&path).unwrap().spec.device, Device::Gpu);
    let path = make_job(&root, 1, |v| v["device"] = "tpu".into());
    assert!(Job::load(&path).is_err());
}

fn loaded(model: impl DepthModel + 'static) -> anyhow::Result<Box<dyn DepthModel>> {
    Ok(Box::new(model))
}

#[test]
fn requested_device_is_loaded_once_and_recorded() {
    for (name, device) in [("cpu", Device::Cpu), ("gpu", Device::Gpu)] {
        let root = temp_dir(&format!("record_{name}"));
        let job = Job::load(&make_job(&root, 1, |v| v["device"] = name.into())).unwrap();
        let mut requested = Vec::new();
        let outcome = run_standard(&job, |device| {
            requested.push(device);
            loaded(fake())
        });
        assert_eq!(conclude(&job, outcome), EXIT_OK);
        assert_eq!(requested, [device]);
        let result = read_json(&job.directory.join("result.json"));
        assert_eq!(result["device_used"], name);
        assert!(result.get("fallback_reason").is_none());
        let progress = read_json(&job.directory.join("progress.json"));
        assert_eq!(progress["message"], "");
    }
}

/// 失敗したジョブは result.json を残さず、書きかけの作業ファイルも残さない。
fn assert_failed(job: &Job, stage: &str, reason: &str) {
    let progress = read_json(&job.directory.join("progress.json"));
    assert_eq!(progress["status"], "error", "{progress}");
    assert_eq!(progress["stage"], stage, "{progress}");
    assert!(
        progress["message"].as_str().unwrap().contains(reason),
        "{progress}"
    );
    assert!(!job.directory.join("result.json").exists());
    assert!(!job.directory.join("raw").exists());
    assert!(!job.spec.output_dir.exists());
}

#[test]
fn gpu_load_failure_stops_without_switching_to_cpu() {
    let root = temp_dir("gpu_load");
    let job = Job::load(&make_job(&root, 2, |v| v["device"] = "gpu".into())).unwrap();
    let mut requested = Vec::new();
    let outcome = run_standard(&job, |device| {
        requested.push(device);
        match device {
            Device::Gpu => Err(anyhow::anyhow!("no adapter")),
            Device::Cpu => loaded(fake()),
        }
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_eq!(requested, [Device::Gpu]);
    assert_failed(&job, "gpu_failed", "no adapter");
}

#[test]
fn gpu_inference_failure_stops_and_removes_partial_files() {
    let root = temp_dir("gpu_infer");
    let job = Job::load(&make_job(&root, 2, |v| v["device"] = "gpu".into())).unwrap();
    let mut requested = Vec::new();
    // 1枚目の作業ファイルを書いた後、2枚目で失敗する。
    let outcome = run_standard(&job, |device| {
        requested.push(device);
        match device {
            Device::Gpu => loaded(FailingModel {
                inner: fake(),
                fail_at: 2,
            }),
            Device::Cpu => loaded(fake()),
        }
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_eq!(requested, [Device::Gpu]);
    assert_failed(&job, "gpu_failed", "device removed");
}

#[test]
fn cpu_failure_is_a_plain_error() {
    let root = temp_dir("cpu_infer");
    let job = Job::load(&make_job(&root, 2, |_| {})).unwrap();
    let outcome = run_standard(&job, |_| {
        loaded(FailingModel {
            inner: fake(),
            fail_at: 2,
        })
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_failed(&job, "error", "device removed");
}

/// ONNX Runtime が返すWindowsのエラー文はCP932で、UTF-8として読むと文字化けする。
#[test]
fn error_reason_drops_mojibake() {
    assert_eq!(
        clean_reason("code 887A0002 \u{FFFD}I\u{FFFD}u"),
        "code 887A0002"
    );
    assert_eq!(clean_reason("plain message\n"), "plain message");
    assert!(clean_reason(&"x".repeat(2000)).len() <= 500);
}

/// 実モデルをGPU（DirectML）で推論し、CPUと一致することを確かめる。
#[test]
fn real_model_gpu_matches_cpu() {
    let Some(path) = std::env::var_os("DEPTH_MAP_MODEL") else {
        eprintln!("DEPTH_MAP_MODEL 未指定のため省略");
        return;
    };
    let mut gpu = match OnnxDepth::load_gpu(Path::new(&path), None) {
        Ok(model) => model,
        Err(error) => {
            eprintln!("GPUを使えないため省略: {error:#}");
            return;
        }
    };
    let mut cpu = OnnxDepth::load(Path::new(&path)).unwrap();
    let image = RgbImage::from_fn(320, 180, |x, y| image::Rgb([x as u8, y as u8, 128]));
    let (a, b) = (cpu.infer(&image).unwrap(), gpu.infer(&image).unwrap());
    let max = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max);
    eprintln!("CPU/GPU max abs diff: {max}");
    assert!(max < 1e-2, "CPU/GPU differ: {max}");
}

/// 実エンジン: 存在しないアダプター番号を指定すると DirectML の初期化が失敗する。
/// exe は CPU に切り替えず、gpu_failed を残して異常終了する。
/// 初期化の時点で失敗するのでモデルの中身は読まれず、実モデルは要らない。
fn assert_exe_reports_gpu_failure(job_path: &Path) {
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_depth_map_worker"))
        .arg("--job")
        .arg(job_path)
        .env(DML_DEVICE_ENV, "99")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(EXIT_ERROR));
    let job = Job::load(job_path).unwrap();
    assert_failed(&job, "gpu_failed", "DirectML");
}

#[test]
fn exe_stops_on_a_missing_adapter_in_standard_mode() {
    let root = temp_dir("exe_standard");
    assert_exe_reports_gpu_failure(&make_job(&root, 1, |v| v["device"] = "gpu".into()));
}

#[test]
fn exe_stops_on_a_missing_adapter_in_video_mode() {
    let root = temp_dir("exe_video");
    let path = make_job(&root, 1, |v| {
        v["device"] = "gpu".into();
        v["mode"] = "video".into();
        v["video_resolution"] = "standard".into();
    });
    // 100x10 の横長なので、294x518 のグラフ3つがあるように見せる。
    for kind in ["enc3", "temporal", "decoder"] {
        std::fs::write(root.join(format!("vda_s_{kind}_294x518.onnx")), b"fake").unwrap();
    }
    assert_exe_reports_gpu_failure(&path);
}
