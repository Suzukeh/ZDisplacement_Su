//! 動画用モード（VDA Small）の、推論エンジンに依存しない部分のテスト。
//! 期待値は公式実装（utils/util.py・video_depth.py の commit 4f5ae23）と OpenCV 5.1 で作った。
use depth_map_core::job::{Device, VideoResolution};
use depth_map_worker::vda::*;
use depth_map_worker::{EXIT_ERROR, Job, Outcome, conclude};
use image::RgbImage;
use std::path::{Path, PathBuf};

fn close(actual: &[f32], expected: &[f32], tolerance: f32) {
    assert_eq!(actual.len(), expected.len());
    for (index, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (a - b).abs() <= tolerance,
            "[{index}] {a} != {b} ({actual:?})"
        );
    }
}

#[test]
fn window_plan_matches_the_official_keyframe_nesting() {
    // 1フレームでも末尾の繰り返しで32枚の窓を1つ作る。
    assert_eq!(window_plan(1), vec![[0usize; WINDOW]]);
    assert_eq!(window_plan(22).len(), 1);
    let two = window_plan(23);
    assert_eq!(two.len(), 2);
    assert_eq!(&two[1][..3], &[0, 12, 22]);
    assert_eq!(two[1][31], 22);
    let three = window_plan(64);
    assert_eq!(three.len(), 3);
    assert_eq!(
        three[2],
        [
            0, 34, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 63, 63,
            63, 63, 63, 63, 63, 63, 63, 63, 63, 63
        ]
    );
}

#[test]
fn scale_and_shift_is_the_least_squares_fit() {
    let (scale, shift) = scale_and_shift(&[&[1.0, 2.0], &[3.0, 4.0]], &[&[3.5, 5.5], &[7.4, 9.6]]);
    close(&[scale, shift], &[2.02, 1.45], 1e-4);
    // 解が定まらない（予測が一定）なら変換しない。
    assert_eq!(scale_and_shift(&[&[2.0, 2.0]], &[&[1.0, 3.0]]), (1.0, 0.0));
}

/// 真の深度（フレーム i は一定値 10+i）を、窓ごとに別のアフィン変換で返しても元に戻る。
#[test]
fn aligner_recovers_a_consistent_scale_across_windows() {
    let frames = 64;
    // 画素ごとに値を変えて、scale と shift の両方が決まるようにする。
    let truth = |i: usize| vec![10.0 + i as f32, 20.0 + i as f32 * 0.5];
    let mut aligner = Aligner::default();
    let mut output = Vec::new();
    for (k, ids) in window_plan(frames).iter().enumerate() {
        let (a, b) = (1.0 + k as f32 * 0.5, k as f32 * 3.0);
        let window = ids
            .iter()
            .map(|&i| truth(i).iter().map(|v| (v - b) / a).collect())
            .collect();
        output.extend(aligner.push(window));
    }
    output.extend(aligner.finish());
    assert!(output.len() >= frames);
    for (i, depth) in output.iter().take(frames).enumerate() {
        close(depth, &truth(i), 1e-3);
    }
}

#[test]
fn overlap_is_blended_linearly_over_eight_frames() {
    let mut aligner = Aligner::default();
    // 1つ目の窓は0。2つ目は整列用の先頭2枚を一致させ、残りを7にする。
    let mut output = aligner.push(vec![vec![0.0, 1.0]; WINDOW]);
    let mut second = vec![vec![7.0, 8.0]; WINDOW];
    second[0] = vec![0.0, 1.0];
    second[1] = vec![0.0, 1.0];
    output.extend(aligner.push(second));
    output.extend(aligner.finish());
    assert_eq!(output.len(), WINDOW + STEP);
    let first: Vec<f32> = output[24..32].iter().map(|d| d[0]).collect();
    close(&first, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], 1e-4);
    assert_eq!(output[23], vec![0.0, 1.0]);
    close(&output[32], &[7.0, 8.0], 1e-4);
}

const PLANE: [f32; 20] = [
    0.0, 10.0, 3.0, 7.0, 1.0, 5.0, 2.0, 9.0, 4.0, 8.0, 6.0, 6.0, 1.0, 0.0, 2.0, 3.0, 8.0, 5.0, 9.0,
    4.0,
];

#[test]
fn cubic_resize_matches_opencv_inter_cubic() {
    close(
        &resize_cubic(&PLANE, 5, 4, 3, 2),
        &[3.35706, 6.75, 5.26968, 5.75405, 2.25, 3.07292],
        1e-3,
    );
    let large = resize_cubic(&PLANE, 5, 4, 8, 6);
    close(
        &large[..8],
        &[
            -1.46713, 5.01248, 10.73163, 4.91167, 3.31276, 7.28326, 3.7304, -0.24523,
        ],
        1e-3,
    );
    close(
        &large[40..],
        &[
            2.23512, 5.30341, 8.24489, 5.95597, 6.61281, 9.78422, 6.94187, 3.65303,
        ],
        1e-3,
    );
}

#[test]
fn bilinear_resize_aligns_the_corners() {
    close(
        &resize_aligned(&PLANE, 5, 4, 7, 3),
        &[
            0.0, 6.66667, 7.66667, 3.0, 5.66667, 5.0, 1.0, 5.5, 4.5, 4.33333, 5.0, 3.0, 3.0, 5.0,
            3.0, 6.33333, 7.0, 5.0, 7.66667, 7.33333, 4.0,
        ],
        1e-3,
    );
}

#[test]
fn preprocess_normalizes_each_channel() {
    let image = RgbImage::from_pixel(32, 18, image::Rgb([255, 0, 128]));
    let tensor = preprocess_video(
        &image,
        ModelShape {
            height: 14,
            width: 28,
        },
    );
    assert_eq!(tensor.len(), 3 * 14 * 28);
    let plane = 14 * 28;
    close(
        &[tensor[0], tensor[plane], tensor[2 * plane]],
        &[
            (1.0 - 0.485) / 0.229,
            (0.0 - 0.456) / 0.224,
            (128.0 / 255.0 - 0.406) / 0.225,
        ],
        1e-5,
    );
}

#[test]
fn percentiles_ignore_outliers_and_non_finite_values() {
    let values: Vec<f32> = (0..1000).map(|v| v as f32).collect();
    let mut histogram = Histogram::new(0.0, 999.0);
    histogram.add(&values);
    histogram.add(&[f32::NAN, f32::INFINITY]);
    // numpy.percentile(arange(1000), [0.5, 99.5]) = [4.995, 994.005]
    close(
        &[histogram.quantile(0.005), histogram.quantile(0.995)],
        &[4.995, 994.005],
        1.0,
    );
    let mut flat = Histogram::new(2.0, 2.0);
    flat.add(&[2.0, 2.0]);
    assert_eq!((flat.quantile(0.005), flat.quantile(0.995)), (2.0, 2.0));
}

#[test]
fn shape_follows_orientation_and_resolution() {
    use VideoResolution::{High, Standard};
    let shape = |r, w, h| {
        let s = model_shape(r, w, h);
        (s.height, s.width)
    };
    assert_eq!(shape(Standard, 1920, 1080), (294, 518));
    assert_eq!(shape(Standard, 1080, 1920), (518, 294));
    assert_eq!(shape(High, 1920, 1080), (518, 924));
    assert_eq!(shape(High, 1080, 1920), (924, 518));
    // 4:3 は横長の形状へ引き伸ばす。正方形は横長扱い。
    assert_eq!(shape(Standard, 640, 480), (294, 518));
    assert_eq!(shape(Standard, 500, 500), (294, 518));
}

#[test]
fn auto_resolution_needs_a_gpu_with_enough_free_memory() {
    use VideoResolution::{Auto, High, Standard};
    const GIB: u64 = 1 << 30;
    let auto = |device, free| resolve_resolution(Auto, device, free);
    assert_eq!(auto(Device::Gpu, Some(6 * GIB)), High);
    assert_eq!(auto(Device::Gpu, Some(6 * GIB - 1)), Standard);
    assert_eq!(auto(Device::Gpu, None), Standard);
    assert_eq!(auto(Device::Cpu, Some(32 * GIB)), Standard);
    assert_eq!(resolve_resolution(High, Device::Cpu, None), High);
    assert_eq!(
        resolve_resolution(Standard, Device::Gpu, Some(32 * GIB)),
        Standard
    );
}

// ---- ジョブ全体（偽モデル） ----

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("depth_vda_test_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_job(root: &Path, frames: usize, device: &str, resolution: &str) -> Job {
    let job_dir = root.join("job");
    let input = job_dir.join("input");
    std::fs::create_dir_all(&input).unwrap();
    for index in 0..frames {
        // 左半分が暗く右半分が明るい。
        RgbImage::from_fn(64, 36, |x, _| {
            image::Rgb([if x < 32 { 20 } else { 220 }; 3])
        })
        .save(input.join(format!("frame_{index:06}.png")))
        .unwrap();
    }
    let model = root.join("vda_s_weights.bin");
    std::fs::write(&model, b"fake weights").unwrap();
    let value = serde_json::json!({
        "version": 1, "job_id": "unit", "input_dir": input, "output_dir": job_dir.join("depth"),
        "frame_count": frames, "fps_num": 30, "fps_den": 1, "source_start_frame": 0,
        "source_snapshot": "test", "source_hash": "abc", "model_path": model,
        "device": device, "mode": "video", "video_resolution": resolution,
    });
    let path = job_dir.join("job.json");
    std::fs::write(&path, value.to_string()).unwrap();
    Job::load(&path).unwrap()
}

/// 赤チャンネルの正規化値をそのまま深度にする偽モデル。`fail_at` 回目の decode で失敗する。
struct Fake {
    shape: ModelShape,
    decodes: usize,
    fail_at: Option<usize>,
}

impl VideoModel for Fake {
    fn encode(&mut self, input: Vec<f32>) -> anyhow::Result<Features> {
        let (h, w) = (self.shape.height as usize, self.shape.width as usize);
        assert_eq!(input.len(), 3 * h * w);
        Ok(Features {
            r1: (vec![1, 1, h, w], input[..h * w].to_vec()),
            ..Features::default()
        })
    }
    fn temporal(&mut self, window: &[&Features]) -> anyhow::Result<Blob> {
        assert_eq!(window.len(), WINDOW);
        Ok((vec![WINDOW], Vec::new()))
    }
    fn decode(
        &mut self,
        _p3: &Blob,
        _index: usize,
        features: &Features,
    ) -> anyhow::Result<Vec<f32>> {
        self.decodes += 1;
        if self.fail_at == Some(self.decodes) {
            anyhow::bail!("device removed");
        }
        // 実モデルと同じく非負にする。
        Ok(features.r1.1.iter().map(|v| v + 3.0).collect())
    }
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn assert_depth_pngs(job: &Job, frames: usize) {
    for index in 0..frames {
        let image = image::open(job.spec.output_dir.join(format!("depth_{index:06}.png")))
            .unwrap()
            .to_rgb8();
        assert_eq!(image.dimensions(), (64, 36));
        // 3次補間の行き過ぎが 0.5% / 99.5% 点になるため、端の値は少し内側になる。
        assert!(image.get_pixel(1, 1)[0] < 25);
        assert!(image.get_pixel(62, 34)[0] > 230);
    }
    assert!(!job.directory.join("raw").exists());
}

#[test]
fn video_job_writes_every_frame_and_records_mode() {
    let root = temp_dir("complete");
    let job = make_job(&root, 25, "cpu", "auto");
    let outcome = run_video(&job, Some(1 << 40), |device, shape| {
        assert_eq!((device, shape.height, shape.width), (Device::Cpu, 294, 518));
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: None,
        }))
    })
    .unwrap();
    assert_eq!(outcome, Outcome::Completed);
    assert_depth_pngs(&job, 25);
    assert!(!job.spec.output_dir.join("depth_000025.png").exists());
    let result = read_json(&job.directory.join("result.json"));
    assert_eq!(result["status"], "completed");
    assert_eq!(result["mode"], "video");
    assert_eq!(result["resolution"], "standard");
    assert_eq!(result["model_input"], serde_json::json!([294, 518]));
    assert_eq!(result["device_used"], "cpu");
    assert!(result.get("fallback_reason").is_none());
    assert_eq!(result["model_sha256"].as_str().unwrap().len(), 64);
    let progress = read_json(&job.directory.join("progress.json"));
    assert_eq!(progress["status"], "completed");
    assert_eq!(progress["completed_frames"], 25);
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
fn gpu_load_failure_stops_a_video_job_without_switching_to_cpu() {
    let root = temp_dir("gpu_load");
    let job = make_job(&root, 2, "gpu", "high");
    let mut loads = Vec::new();
    let outcome = run_video(&job, None, |device, shape| {
        loads.push((device, shape.height));
        if device == Device::Gpu {
            anyhow::bail!("no adapter");
        }
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: None,
        }))
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_eq!(loads, vec![(Device::Gpu, 518)]);
    assert_failed(&job, "gpu_failed", "no adapter");
}

#[test]
fn gpu_inference_failure_stops_a_video_job_and_removes_partial_files() {
    let root = temp_dir("gpu_infer");
    // 2つ目の窓の途中で失敗させ、確定済みフレームの作業ファイルがある状態にする。
    let job = make_job(&root, 25, "gpu", "auto");
    let mut loads = Vec::new();
    let outcome = run_video(&job, Some(8 << 30), |device, shape| {
        loads.push((device, shape.height));
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: (device == Device::Gpu).then_some(WINDOW + 2),
        }))
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_eq!(loads, vec![(Device::Gpu, 518)]);
    assert_failed(&job, "gpu_failed", "device removed");
}

#[test]
fn cpu_failure_is_a_plain_error() {
    let root = temp_dir("error");
    let job = make_job(&root, 2, "cpu", "auto");
    let outcome = run_video(&job, None, |_, shape| {
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: Some(1),
        }))
    });
    assert_eq!(conclude(&job, outcome), EXIT_ERROR);
    assert_failed(&job, "error", "device removed");
}

#[test]
fn input_errors_are_not_gpu_failures() {
    let root = temp_dir("input");
    let job = make_job(&root, 3, "gpu", "standard");
    RgbImage::new(32, 32)
        .save(job.spec.input_dir.join("frame_000002.png"))
        .unwrap();
    let mut loads = 0;
    let error = run_video(&job, None, |_, shape| {
        loads += 1;
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: None,
        }))
    })
    .unwrap_err();
    assert!(format!("{error:#}").contains("size changed"), "{error:#}");
    assert_eq!(loads, 1);
    assert_eq!(conclude(&job, Err(error)), EXIT_ERROR);
    assert_failed(&job, "error", "size changed");
}

#[test]
fn cancel_flag_stops_a_video_job() {
    let root = temp_dir("cancel");
    let job = make_job(&root, 3, "cpu", "auto");
    std::fs::write(job.directory.join("cancel.flag"), b"cancel").unwrap();
    let outcome = run_video(&job, None, |_, shape| {
        Ok(Box::new(Fake {
            shape,
            decodes: 0,
            fail_at: None,
        }))
    })
    .unwrap();
    assert_eq!(outcome, Outcome::Cancelled);
    assert!(!job.directory.join("result.json").exists());
    assert_eq!(
        read_json(&job.directory.join("progress.json"))["status"],
        "cancelled"
    );
}

/// 実モデルで、試作（公式の整列を元の大きさで行う Python 版）との差を測る。
///   VDA_MODEL=<vda_s_weights.bin> VDA_FRAMES=<frame_000000.png のフォルダー>
///   VDA_REF=<float32 の .npy [N,H,W]> VDA_DEVICE=cpu|gpu VDA_RESOLUTION=standard|high
///   cargo test --release -p depth-map-worker --test vda_tests -- --ignored --nocapture
#[test]
#[ignore]
fn real_video_model_matches_the_prototype() {
    let env =
        |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} を指定してください"));
    let model = PathBuf::from(env("VDA_MODEL"));
    let frames = PathBuf::from(env("VDA_FRAMES"));
    let npy = std::fs::read(env("VDA_REF")).unwrap();
    // .npy v1.0: magic(6) version(2) header_len(u16) header data
    let data = &npy[10 + u16::from_le_bytes([npy[8], npy[9]]) as usize..];
    let reference: Vec<f32> = data
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let device = if env("VDA_DEVICE") == "gpu" {
        Device::Gpu
    } else {
        Device::Cpu
    };
    let resolution = if env("VDA_RESOLUTION") == "high" {
        VideoResolution::High
    } else {
        VideoResolution::Standard
    };
    let read =
        |index: usize| Ok(image::open(frames.join(format!("frame_{index:06}.png")))?.to_rgb8());
    let (width, height) = read(0).map(|i: RgbImage| i.dimensions()).unwrap_or((0, 0));
    let pixels = (width * height) as usize;
    let count = reference.len() / pixels;
    let shape = model_shape(resolution, width, height);
    let started = std::time::Instant::now();
    let mut loaded = OnnxVideo::load(&model, shape, device, None).unwrap();
    let load_seconds = started.elapsed().as_secs_f64();
    let (mut max, mut sum, mut done) = (0f32, 0f64, 0usize);
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    let completed = video_depths(
        count,
        shape,
        &mut loaded,
        read,
        |_, _, _| Ok(true),
        |index, depth| {
            assert_eq!(index, done);
            done += 1;
            let full = resize_aligned(
                depth,
                shape.width as usize,
                shape.height as usize,
                width as usize,
                height as usize,
            );
            for (a, &b) in full
                .iter()
                .zip(&reference[index * pixels..(index + 1) * pixels])
            {
                max = max.max((a - b).abs());
                sum += f64::from((a - b).abs());
                low = low.min(b);
                high = high.max(b);
            }
            Ok(())
        },
    );
    assert!(matches!(completed, Ok(true)));
    assert_eq!(done, count);
    println!(
        "frames {count} {width}x{height} model {}x{} {device:?}: max_abs_diff {max:.6} mean {:.7} range {:.3} max/range {:.2e} load {load_seconds:.1}s total {:.1}s",
        shape.height,
        shape.width,
        sum / (count * pixels) as f64,
        high - low,
        max / (high - low),
        started.elapsed().as_secs_f64()
    );
    assert!(max / (high - low) < 0.02);
}

/// 実機のGPUで空き専用メモリを表示する（nvidia-smi などと見比べる）。
#[test]
#[ignore]
fn real_free_vram_is_reported() {
    let free = depth_map_worker::vram::free_dedicated_memory(None).expect("取得できません");
    println!("free dedicated VRAM: {} MiB", free >> 20);
}
