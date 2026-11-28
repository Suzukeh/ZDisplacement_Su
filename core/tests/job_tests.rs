use depth_map_core::{core::SourceSnapshot, job::*};
use std::path::PathBuf;

fn source() -> SourceSnapshot {
    SourceSnapshot {
        scene_id: 0,
        object_id: 1,
        name: "写真".into(),
        layer: 0,
        start: 20,
        end: 24,
        fps_num: 30000,
        fps_den: 1001,
        alias: "速度=200".into(),
        apply_effects: true,
    }
}
fn job() -> JobSpec {
    JobSpec::new(
        &source(),
        &PathBuf::from("C:/maps/test"),
        PathBuf::from("C:/model.onnx"),
    )
    .unwrap()
}
fn result() -> WorkerResult {
    let j = job();
    WorkerResult {
        version: 1,
        status: "completed".into(),
        output_dir: j.output_dir,
        frame_count: 5,
        fps_num: 30000,
        fps_den: 1001,
        width: 640,
        height: 360,
        source_hash: j.source_hash,
        model_sha256: "a".repeat(64),
        device_used: Device::Cpu,
        mode: Mode::Standard,
        resolution: None,
    }
}
#[test]
fn job_uses_inclusive_source_frames_and_original_rate() {
    let j = job();
    assert_eq!(
        (j.source_start_frame, j.frame_count, j.fps_num, j.fps_den),
        (20, 5, 30000, 1001)
    );
    assert!(j.source_snapshot.contains("速度=200"));
    let json = serde_json::to_value(&j).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(
        PathBuf::from(json["input_dir"].as_str().unwrap()),
        PathBuf::from("C:/maps/test/input")
    );
}
#[test]
fn invalid_ranges_and_fps_are_rejected() {
    let mut s = source();
    s.end = 19;
    assert!(JobSpec::new(&s, &PathBuf::from("C:/a"), PathBuf::new()).is_err());
    s.end = 20;
    s.fps_den = 0;
    assert!(JobSpec::new(&s, &PathBuf::from("C:/a"), PathBuf::new()).is_err());
}
#[test]
fn partial_or_foreign_results_cannot_be_placed() {
    let j = job();
    let good = result();
    assert!(good.validate(&j, false).is_ok());
    let mut bad = good.clone();
    bad.status = "running".into();
    assert!(bad.validate(&j, false).is_err());
    bad = good.clone();
    bad.frame_count -= 1;
    assert!(bad.validate(&j, false).is_err());
    bad = good.clone();
    bad.source_hash.clear();
    assert!(bad.validate(&j, false).is_err());
    bad = good;
    bad.fps_den = 1;
    assert!(bad.validate(&j, false).is_err());
}
#[test]
fn row_padding_is_not_interpreted_as_image_pixels() {
    let bytes = [1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8, 0, 0, 0, 0];
    assert_eq!(
        packed_rgba(&bytes, 1, 2, 8).unwrap(),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert!(packed_rgba(&bytes[..7], 1, 2, 8).is_err());
    assert!(packed_rgba(&bytes, 1, 2, 3).is_err());
}
#[test]
fn fps_is_written_as_an_exact_fraction() {
    let j = job();
    let mut map = SavedMap {
        source: source(),
        job: j,
        job_dir: PathBuf::from("C:/maps/test"),
        result: result(),
        placed_layer: None,
    };
    map.result.frame_count = 5;
    map.job.source_snapshot = serde_json::to_string(&source()).unwrap();
    map.result.source_hash = map.job.source_hash.clone();
    // 実ファイル検査は省くため、項目生成は検証を通した後に行う。
    let items = map_items(&map);
    assert!(items.is_err(), "存在しないPNGを完成扱いにしてはいけない");
    assert_eq!(as_number("30000/1001").unwrap(), 30000.0 / 1001.0);
    assert_eq!(as_number("30"), Some(30.0));
    assert_eq!(as_number("\"24\""), Some(24.0));
    assert_eq!(as_number("1/0"), None);
}

#[test]
fn unknown_project_version_is_not_silently_overwritten() {
    assert!(ProjectData::parse("{\"version\":2,\"maps\":[]}").is_err());
    let text = serde_json::to_string(&ProjectData::default()).unwrap();
    assert!(ProjectData::parse(&text).is_ok());
}

/// AviUtl2 の画像読み込みは `/` と `\` が混在したパスで失敗する（0x8007007B）。
/// 保存先を `D:/maps` のように入力しても、obj2 へ渡す値は `\` にそろえる。
#[test]
fn folder_value_uses_backslashes_only() {
    let value = folder_value(&PathBuf::from("D:/maps").join("map-1").join("depth")).unwrap();
    assert_eq!(value, r"D:\maps\map-1\depth");
    assert!(folder_value(&PathBuf::from("D:/a\nb")).is_err());
}

#[test]
fn device_defaults_to_cpu_and_old_settings_still_load() {
    assert_eq!(Settings::default().device, Device::Cpu);
    // device が無い v1.0.0 の settings.json は、他の値を保ったまま CPU になる。
    let old = r#"{"worker":"","model":"C:/m.onnx","cache_root":"C:/c","apply_effects":false,"output_layer":3}"#;
    let settings: Settings = serde_json::from_str(old).unwrap();
    assert_eq!(settings.device, Device::Cpu);
    assert_eq!((settings.apply_effects, settings.output_layer), (false, 3));
    let settings: Settings = serde_json::from_str(r#"{"device":"gpu"}"#).unwrap();
    assert_eq!(settings.device, Device::Gpu);
    assert_eq!(serde_json::to_value(&settings).unwrap()["device"], "gpu");
}

#[test]
fn job_device_is_optional_and_defaults_to_cpu() {
    let mut value = serde_json::to_value(job()).unwrap();
    assert_eq!(value["device"], "cpu");
    assert_eq!(value["version"], 1);
    value.as_object_mut().unwrap().remove("device");
    let old: JobSpec = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(old.device, Device::Cpu);
    value["device"] = "gpu".into();
    let gpu: JobSpec = serde_json::from_value(value).unwrap();
    assert_eq!(gpu.device, Device::Gpu);
}

#[test]
fn result_reports_the_device_used_and_old_results_still_load() {
    // 旧ワーカー・保存済みプロジェクトの結果には device_used が無い（CPUで解析されたもの）。
    let mut value = serde_json::to_value(result()).unwrap();
    value.as_object_mut().unwrap().remove("device_used");
    let mut old: WorkerResult = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(old.device_used, Device::Cpu);
    assert!(old.validate(&job(), false).is_ok());
    assert_eq!(old.device_note(), "CPUで解析");
    old.device_used = Device::Gpu;
    assert_eq!(old.device_note(), "GPU（DirectML）で解析");

    // CPUへ自動で切り替えていた版の fallback_reason は、読めるが書き戻さない。
    value["fallback_reason"] = "DirectML error".into();
    let old: WorkerResult = serde_json::from_value(value).unwrap();
    assert!(old.validate(&job(), false).is_ok());
    let written = serde_json::to_value(&old).unwrap();
    assert!(written.get("fallback_reason").is_none());
}

#[test]
fn gpu_failure_is_explained_with_a_cpu_suggestion() {
    let progress = |status: &str, stage: &str, message: &str| {
        serde_json::json!({"status": status, "stage": stage, "completed_frames": 0,
            "total_frames": 5, "message": message})
        .to_string()
    };
    let guide = gpu_failure_guide(&progress(
        "error",
        GPU_FAILED_STAGE,
        "推論に失敗しました:\r\n  device removed",
    ))
    .unwrap();
    assert!(
        guide.starts_with("GPUでの解析に失敗しました（推論に失敗しました: device removed）"),
        "{guide}"
    );
    assert!(guide.contains("CPU に切り替えて"), "{guide}");
    assert!(guide.contains("『解析して保存』"), "{guide}");
    assert!(guide.contains("「CPUで再実行」"), "{guide}");

    // ONNX Runtime のWindowsのエラーは、ビルド元のパスとアドレスが先に付く。案内では
    // それを省いて、何に失敗したかとエラーコードを残す。
    let ort = progress(
        "error",
        GPU_FAILED_STAGE,
        r"DirectML を初期化できません: D:\a\ort-artifacts\onnxruntime\core\providers\dml\dml_provider_factory.cc(515)\depth_map_worker.exe!00007FF7C65FECDD: (caller: 00007FF7C65FCAD4) Exception(1) tid(634) 887A0002",
    );
    let guide = gpu_failure_guide(&ort).unwrap();
    assert!(
        guide.starts_with("GPUでの解析に失敗しました（DirectML を初期化できません: 887A0002）"),
        "{guide}"
    );

    // 長い原因は要約し、案内が読めるようにする。
    let long = gpu_failure_guide(&progress("error", GPU_FAILED_STAGE, &"あ".repeat(500))).unwrap();
    assert!(long.chars().count() < 300, "{long}");
    assert!(long.contains('…'), "{long}");

    // GPU以外の失敗や、壊れた progress.json は対象外。
    assert_eq!(gpu_failure_guide(&progress("error", "error", "x")), None);
    assert_eq!(
        gpu_failure_guide(&progress("running", GPU_FAILED_STAGE, "")),
        None
    );
    assert_eq!(gpu_failure_guide("{"), None);
}

#[test]
fn files_without_mode_fields_still_load() {
    // v1.0.x が書いた settings.json / job.json / result.json は標準モードとして読める。
    let settings: Settings = serde_json::from_str(
        r#"{"worker":"C:/w.exe","model":"C:/m.onnx","cache_root":"C:/maps","apply_effects":false,"output_layer":3,"device":"gpu"}"#,
    )
    .unwrap();
    assert_eq!(settings.mode, Mode::Standard);
    assert_eq!(settings.video_resolution, VideoResolution::Auto);
    assert_eq!(settings.model, PathBuf::from("C:/m.onnx"));
    assert_eq!((settings.output_layer, settings.device), (3, Device::Gpu));

    let mut value = serde_json::to_value(job()).unwrap();
    let object = value.as_object_mut().unwrap();
    object.remove("mode");
    object.remove("video_resolution");
    let old: JobSpec = serde_json::from_value(value).unwrap();
    assert_eq!(old.mode, Mode::Standard);
    assert_eq!(old.video_resolution, VideoResolution::Auto);

    let mut value = serde_json::to_value(result()).unwrap();
    let object = value.as_object_mut().unwrap();
    object.remove("mode");
    object.remove("resolution");
    let old: WorkerResult = serde_json::from_value(value).unwrap();
    assert_eq!((old.mode, old.resolution), (Mode::Standard, None));
    old.validate(&job(), false).unwrap();
}

#[test]
fn video_mode_is_written_in_lowercase() {
    let mut spec = job();
    spec.mode = Mode::Video;
    spec.video_resolution = VideoResolution::High;
    let value = serde_json::to_value(&spec).unwrap();
    assert_eq!(value["mode"], "video");
    assert_eq!(value["video_resolution"], "high");
}

#[test]
fn settings_validate_only_the_model_of_the_selected_mode() {
    let existing = std::env::current_exe().unwrap();
    let mut settings = Settings {
        worker: existing.clone(),
        model: PathBuf::from("C:/missing/standard.onnx"),
        video_model: existing.clone(),
        cache_root: std::env::temp_dir(),
        ..Settings::default()
    };
    assert!(settings.validate().is_err());
    settings.mode = Mode::Video;
    settings.validate().unwrap();
    assert_eq!(settings.selected_model(), existing.as_path());
    settings.video_model = PathBuf::from("C:/missing/vda_s_weights.bin");
    assert!(settings.validate().is_err());
}

#[test]
fn summary_note_names_the_video_mode_and_resolution() {
    let mut value = result();
    assert_eq!(value.summary_note(), "CPUで解析");
    value.mode = Mode::Video;
    value.resolution = Some(VideoResolution::High);
    value.device_used = Device::Gpu;
    assert_eq!(
        value.summary_note(),
        "動画用・高精細、GPU（DirectML）で解析"
    );
}
