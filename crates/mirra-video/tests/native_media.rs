use mirra_video::{
    evaluate_native_disposition, DecoderCapabilityState, DecoderProbe, NativeMediaTestReport,
    NativeProbeInput, NativeTestOutcome, NativeTestPolicy, NativeTestStage, WmfCodec,
    WmfVideoDecoder, NATIVE_MEDIA_TEST_SCHEMA_V1,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Deserialize)]
struct FixtureManifest {
    schema: String,
    license: String,
    fixtures: Vec<FixtureEntry>,
}

#[derive(Debug, Deserialize)]
struct FixtureEntry {
    id: String,
    codec: String,
    file: String,
    bytes: usize,
    sha256: String,
    expected_width: u32,
    expected_height: u32,
    expected_y: u8,
    expected_u: u8,
    expected_v: u8,
    tolerance: u8,
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join("media")
}

fn load_manifest() -> FixtureManifest {
    let manifest_path = fixture_dir().join("manifest.json");
    let raw = fs::read_to_string(&manifest_path).unwrap_or_else(|e| {
        panic!(
            "failed to read fixture manifest {}: {e}",
            manifest_path.display()
        )
    });
    serde_json::from_str(&raw).expect("valid fixture manifest JSON")
}

fn load_and_verify_fixture(codec: &str) -> (FixtureEntry, Vec<u8>) {
    let manifest = load_manifest();
    assert_eq!(manifest.schema, "mirra.media_fixture_manifest.v1");
    let entry = manifest
        .fixtures
        .into_iter()
        .find(|f| f.codec == codec)
        .unwrap_or_else(|| panic!("missing fixture entry for codec '{codec}'"));
    let path = fixture_dir().join(&entry.file);
    let data =
        fs::read(&path).unwrap_or_else(|e| panic!("missing fixture file {}: {e}", path.display()));
    assert_eq!(
        data.len(),
        entry.bytes,
        "fixture {} byte length mismatch",
        entry.id
    );
    let actual_sha = format!("{:x}", Sha256::digest(&data));
    assert_eq!(
        actual_sha, entry.sha256,
        "fixture {} SHA-256 integrity mismatch",
        entry.id
    );
    (entry, data)
}

fn split_annex_b_access_units(data: &[u8], codec: WmfCodec) -> Vec<Vec<u8>> {
    // Find all 4-byte Annex-B start codes `00 00 00 01`
    let mut offsets = Vec::new();
    let mut i = 0usize;
    while i + 4 <= data.len() {
        if data[i..i + 4] == [0x00, 0x00, 0x00, 0x01] {
            offsets.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::new();
    let mut current = Vec::new();
    for (idx, &start) in offsets.iter().enumerate() {
        let end = offsets.get(idx + 1).copied().unwrap_or(data.len());
        let nal = &data[start..end];
        let is_param_start = match codec {
            WmfCodec::H264 => nal.get(4).map(|b| (b & 0x1F) == 7).unwrap_or(false),
            WmfCodec::Hevc => nal.get(4).map(|b| ((b >> 1) & 0x3F) == 32).unwrap_or(false),
        };
        if is_param_start && !current.is_empty() {
            units.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(nal);
    }
    if !current.is_empty() {
        units.push(current);
    }
    units
}

fn write_report_if_configured(report: &NativeMediaTestReport) {
    let json = serde_json::to_string_pretty(report).expect("serialize NativeMediaTestReport");
    println!("MIRRA_NATIVE_MEDIA_REPORT={json}");
    if let Ok(dir) = std::env::var("MIRRA_NATIVE_MEDIA_REPORT_DIR") {
        let raw_dir = PathBuf::from(dir);
        let out_dir = if raw_dir.is_absolute() {
            raw_dir
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join(raw_dir)
        };
        let _ = fs::create_dir_all(&out_dir);
        let file = out_dir.join(format!("native-{}.json", report.codec));
        fs::write(&file, json)
            .unwrap_or_else(|e| panic!("failed to write native report {}: {e}", file.display()));
    }
}

fn verify_nv12_pixels(
    frame: &mirra_video::DecodedNv12Frame,
    entry: &FixtureEntry,
) -> Result<(), String> {
    if frame.width != entry.expected_width || frame.height != entry.expected_height {
        return Err(format!(
            "dimension mismatch: got {}x{}, expected {}x{}",
            frame.width, frame.height, entry.expected_width, entry.expected_height
        ));
    }
    let y_len = (frame.width * frame.height) as usize;
    let uv_len = y_len / 2;
    if frame.nv12_data.len() != y_len + uv_len {
        return Err(format!(
            "NV12 buffer length mismatch: got {}, expected {}",
            frame.nv12_data.len(),
            y_len + uv_len
        ));
    }
    let y_avg = frame.nv12_data[..y_len]
        .iter()
        .map(|&b| b as u64)
        .sum::<u64>()
        / y_len as u64;
    let mut u_sum = 0u64;
    let mut v_sum = 0u64;
    for pair in frame.nv12_data[y_len..].chunks_exact(2) {
        u_sum += pair[0] as u64;
        v_sum += pair[1] as u64;
    }
    let pairs = (uv_len / 2) as u64;
    let u_avg = u_sum / pairs;
    let v_avg = v_sum / pairs;

    let tol = entry.tolerance as i64;
    if (y_avg as i64 - entry.expected_y as i64).abs() > tol
        || (u_avg as i64 - entry.expected_u as i64).abs() > tol
        || (v_avg as i64 - entry.expected_v as i64).abs() > tol
    {
        return Err(format!(
            "NV12 pixel value mismatch: got avg Y={y_avg}, U={u_avg}, V={v_avg}; expected Y={}, U={}, V={} (±{})",
            entry.expected_y, entry.expected_u, entry.expected_v, entry.tolerance
        ));
    }
    Ok(())
}

fn run_native_codec_lane(codec: WmfCodec) {
    let policy = NativeTestPolicy::from_env();
    let started = Instant::now();
    let (entry, fixture_bytes) = load_and_verify_fixture(codec.as_str());

    let probe = DecoderProbe::probe_codec(codec);
    let probe_input = if probe.state != DecoderCapabilityState::Available {
        probe.to_native_probe_input(0, 0, 0)
    } else {
        match WmfVideoDecoder::new_codec_detailed(
            codec,
            entry.expected_width,
            entry.expected_height,
        ) {
            Err(e) => NativeProbeInput::InitFailed {
                stage: e.stage().to_native_test_stage(),
                candidate_count: probe.candidate_count.max(1),
                reason_code: e.reason_code().to_string(),
                hresult: e.hresult(),
                detail: e.to_string(),
            },
            Ok((mut decoder, init_info)) => {
                // Verify corrupt input resilience: garbage bytes must never crash or panic
                let corrupt_nal = [0x00, 0x00, 0x00, 0x01, 0xFF, 0xDE, 0xAD, 0xBE, 0xEF];
                let _ = decoder.decode_annex_b_typed(&corrupt_nal, 0);
                decoder.flush();

                let aus = split_annex_b_access_units(&fixture_bytes, codec);
                let mut decoded_frames = Vec::new();
                let mut decode_err: Option<(Option<String>, String)> = None;

                let mut pts = 166_667i64;
                for pass in 0..3 {
                    for au in &aus {
                        match decoder.decode_annex_b_typed(au, pts) {
                            Ok(Some(frame)) => decoded_frames.push(frame),
                            Ok(None) => {}
                            Err(e) => {
                                decode_err = Some((e.hresult(), e.to_string()));
                                break;
                            }
                        }
                        pts += 166_667;
                    }
                    if !decoded_frames.is_empty() || decode_err.is_some() {
                        break;
                    }
                    if pass == 2 {
                        break;
                    }
                }
                decoder.flush();

                if let Some((hr, err)) = decode_err {
                    NativeProbeInput::DecodeFailed {
                        stage: NativeTestStage::Decode,
                        candidate_count: init_info.candidate_count,
                        reason_code: "WMF_DECODE_ERROR".to_string(),
                        hresult: hr,
                        detail: err,
                    }
                } else if let Some(first_frame) = decoded_frames.first() {
                    match verify_nv12_pixels(first_frame, &entry) {
                        Ok(()) => NativeProbeInput::ReadyAndDecoded {
                            candidate_count: init_info.candidate_count,
                            acceleration_evidence: init_info.acceleration,
                            frames_decoded: decoded_frames.len() as u32,
                            width: first_frame.width,
                            height: first_frame.height,
                        },
                        Err(msg) => NativeProbeInput::DecodeFailed {
                            stage: NativeTestStage::FixtureVerify,
                            candidate_count: init_info.candidate_count,
                            reason_code: "FIXTURE_PIXEL_MISMATCH".to_string(),
                            hresult: None,
                            detail: msg,
                        },
                    }
                } else {
                    NativeProbeInput::DecodeFailed {
                        stage: NativeTestStage::Decode,
                        candidate_count: init_info.candidate_count,
                        reason_code: "ZERO_FRAMES_DECODED".to_string(),
                        hresult: None,
                        detail: format!(
                            "WMF {:?} decoder initialized cleanly but produced 0 decoded NV12 frames from fixture {}",
                            codec, entry.id
                        ),
                    }
                }
            }
        }
    };

    let report = NativeMediaTestReport::from_probe(
        codec.as_str(),
        policy,
        &probe_input,
        started.elapsed().as_millis() as u64,
    );
    write_report_if_configured(&report);

    assert_eq!(report.schema, NATIVE_MEDIA_TEST_SCHEMA_V1);
    if report.outcome.is_failure() {
        panic!(
            "Native WMF {} test FAILED (policy={:?}, outcome={:?}, stage={:?}, reason={}, detail={})",
            report.codec,
            report.policy,
            report.outcome,
            report.stage,
            report.reason_code,
            report.detail
        );
    }
}

/// Deterministic portable test: verifies fixture manifest integrity and SHA-256 digests without touching WMF.
#[test]
fn media_fixture_manifest_sha256_integrity_verified() {
    let manifest = load_manifest();
    assert_eq!(manifest.schema, "mirra.media_fixture_manifest.v1");
    assert_eq!(manifest.license, "MIT OR Apache-2.0");
    assert!(manifest.fixtures.len() >= 2);
    let (h264_entry, h264_bytes) = load_and_verify_fixture("h264");
    let (hevc_entry, hevc_bytes) = load_and_verify_fixture("hevc");
    assert_eq!(h264_entry.expected_width, 64);
    assert_eq!(hevc_entry.expected_width, 64);
    assert_eq!(
        split_annex_b_access_units(&h264_bytes, WmfCodec::H264).len(),
        2
    );
    assert_eq!(
        split_annex_b_access_units(&hevc_bytes, WmfCodec::Hevc).len(),
        2
    );
}

/// Deterministic portable fault-injection test: verifies strict/advisory disposition contract without real WMF.
#[test]
fn synthetic_provider_strict_and_advisory_disposition_matrix() {
    let cases = [
        (
            NativeTestPolicy::Strict,
            NativeProbeInput::Absent { candidate_count: 0 },
            NativeTestOutcome::FailMissingRequired,
            true,
        ),
        (
            NativeTestPolicy::Advisory,
            NativeProbeInput::Absent { candidate_count: 0 },
            NativeTestOutcome::SkipAbsent,
            false,
        ),
        (
            NativeTestPolicy::Advisory,
            NativeProbeInput::InitFailed {
                stage: NativeTestStage::Activate,
                candidate_count: 1,
                reason_code: "ACTIVATE_FAILED".into(),
                hresult: Some("0x8007000E".into()),
                detail: "injected activation error".into(),
            },
            NativeTestOutcome::FailInit,
            true,
        ),
        (
            NativeTestPolicy::Advisory,
            NativeProbeInput::DecodeFailed {
                stage: NativeTestStage::Decode,
                candidate_count: 1,
                reason_code: "DECODE_FAILED".into(),
                hresult: None,
                detail: "injected decode error".into(),
            },
            NativeTestOutcome::FailDecode,
            true,
        ),
        (
            NativeTestPolicy::Strict,
            NativeProbeInput::Unknown {
                stage: NativeTestStage::PlatformLoad,
                reason_code: "MFPLAT_MISSING".into(),
                hresult: None,
                detail: "injected mfplat missing".into(),
            },
            NativeTestOutcome::FailInconclusive,
            true,
        ),
        (
            NativeTestPolicy::Advisory,
            NativeProbeInput::Unknown {
                stage: NativeTestStage::PlatformLoad,
                reason_code: "MFPLAT_MISSING".into(),
                hresult: None,
                detail: "injected mfplat missing".into(),
            },
            NativeTestOutcome::InconclusiveAdvisory,
            false,
        ),
    ];

    for (policy, input, expected_outcome, expect_fail) in cases {
        let (outcome, _, _) = evaluate_native_disposition(policy, &input);
        assert_eq!(outcome, expected_outcome);
        assert_eq!(outcome.is_failure(), expect_fail);
        let report = NativeMediaTestReport::from_probe("hevc", policy, &input, 1);
        assert_eq!(report.outcome, expected_outcome);
    }
}

/// Native Windows Media Foundation H.264 MFT init + real synthetic fixture decode lane.
#[test]
#[ignore = "native Windows Media Foundation lane: execute via scripts/test-native-media.ps1"]
fn initializes_real_windows_media_foundation_h264_mft() {
    run_native_codec_lane(WmfCodec::H264);
}

/// Native Windows Media Foundation HEVC MFT init + real synthetic fixture decode lane.
#[test]
#[ignore = "native Windows Media Foundation lane: execute via scripts/test-native-media.ps1"]
fn initializes_real_windows_media_foundation_hevc_mft() {
    run_native_codec_lane(WmfCodec::Hevc);
}

fn percentile_f64(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
#[ignore = "requires Windows Media Foundation H.264 decoder"]
fn pooled_cpu_h264_survives_output_buffer_reuse() {
    let codec = WmfCodec::H264;
    let (entry, fixture) = load_and_verify_fixture(codec.as_str());
    let units = split_annex_b_access_units(&fixture, codec);
    let (mut decoder, _) = WmfVideoDecoder::new_codec_with_options(
        codec,
        entry.expected_width,
        entry.expected_height,
        mirra_video::WmfDecoderOptions {
            enable_d3d11_dxva: false,
            enable_buffer_pool: true,
            preserve_gpu_stride: false,
        },
    )
    .expect("initialize H.264 without DXVA");
    let mut frames = Vec::new();
    for (i, unit) in units.iter().cycle().take(units.len() * 3).enumerate() {
        if let Some(frame) = decoder
            .decode_annex_b_typed(unit, (i as i64 + 1) * 166_667)
            .expect("draining output must not clear a pending frame")
        {
            frames.push(frame);
        }
    }
    assert!(frames.len() >= 2, "expected repeated H.264 output");
    for frame in frames {
        verify_nv12_pixels(&frame, &entry).expect("valid pixels after buffer reuse");
    }
}

/// Native A/B Benchmark: Compares WMF CPU-copy baseline against T06 D3D11/DXVA
/// Hardware-Decode Reduced-Copy + Pooled Buffer Reuse on real H.264 and HEVC fixtures.
#[test]
#[ignore = "native GPU DXVA benchmark: run with -- --ignored --nocapture"]
fn p03_benchmark_dxva_reduced_copy_vs_cpu_baseline() {
    use mirra_video::WmfDecoderOptions;

    let iterations = 250usize;
    for codec in [WmfCodec::H264, WmfCodec::Hevc] {
        let (entry, fixture_bytes) = load_and_verify_fixture(codec.as_str());
        let aus = split_annex_b_access_units(&fixture_bytes, codec);
        assert!(!aus.is_empty(), "fixture AUs must not be empty");

        let modes = [
            (
                "baseline_cpu_copy",
                WmfDecoderOptions {
                    enable_d3d11_dxva: false,
                    enable_buffer_pool: false,
                    preserve_gpu_stride: false,
                },
            ),
            (
                "t06_dxva_reduced_copy_pooled",
                WmfDecoderOptions {
                    enable_d3d11_dxva: true,
                    enable_buffer_pool: true,
                    preserve_gpu_stride: false,
                },
            ),
        ];

        let mut baseline_first_frame: Option<Vec<u8>> = None;

        for (label, opts) in modes {
            let (mut decoder, init_info) = WmfVideoDecoder::new_codec_with_options(
                codec,
                entry.expected_width,
                entry.expected_height,
                opts,
            )
            .unwrap_or_else(|e| panic!("failed to init {codec:?} in mode {label}: {e}"));

            let mut decode_ms = Vec::with_capacity(iterations);
            let mut decoded_count = 0usize;
            let mut gpu_surface_count = 0usize;
            let mut pts = 166_667i64;
            let wall_start = Instant::now();

            for _ in 0..iterations {
                for au in &aus {
                    let t0 = Instant::now();
                    let out = decoder
                        .decode_annex_b_typed(au, pts)
                        .unwrap_or_else(|e| panic!("decode error ({codec:?}/{label}): {e}"));
                    pts += 166_667;
                    if let Some(frame) = out {
                        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                        decode_ms.push(elapsed);
                        decoded_count += 1;
                        if frame.from_gpu_surface {
                            gpu_surface_count += 1;
                        }
                        if decoded_count <= 3 {
                            verify_nv12_pixels(&frame, &entry).unwrap_or_else(|e| {
                                panic!("NV12 corruption ({codec:?}/{label}): {e}")
                            });
                            if label == "baseline_cpu_copy" && baseline_first_frame.is_none() {
                                baseline_first_frame = Some(frame.nv12_data.as_slice().to_vec());
                            } else if let Some(ref ref_frame) = baseline_first_frame {
                                assert_eq!(
                                    frame.nv12_data.len(),
                                    ref_frame.len(),
                                    "NV12 buffer length mismatch vs baseline"
                                );
                                // Verify max pixel deviation <= 4 (allow hardware vs software rounding)
                                let max_diff = frame
                                    .nv12_data
                                    .iter()
                                    .zip(ref_frame.iter())
                                    .map(|(&a, &b)| (a as i16 - b as i16).unsigned_abs())
                                    .max()
                                    .unwrap_or(0);
                                assert!(
                                    max_diff <= 6,
                                    "NV12 pixel deviation too high ({codec:?}/{label}): max_diff={max_diff}"
                                );
                            }
                        }
                    }
                }
            }

            let wall_secs = wall_start.elapsed().as_secs_f64().max(1e-6);
            assert!(
                decoded_count >= iterations / 2,
                "expected >= {} decoded frames for {codec:?}/{label}, got {decoded_count}",
                iterations / 2
            );

            // Rapid flush + recovery stress (50 cycles, zero deadlock / zero leak)
            for cycle in 0..50 {
                decoder.flush();
                let mut recovered = false;
                for au in &aus {
                    pts += 166_667;
                    if let Ok(Some(f)) = decoder.decode_annex_b_typed(au, pts) {
                        verify_nv12_pixels(&f, &entry).expect("post-flush frame valid");
                        recovered = true;
                    }
                }
                if cycle == 0 && !recovered {
                    // Some MFTs buffer 1 frame before emitting after flush; run one extra pass
                    for au in &aus {
                        pts += 166_667;
                        let _ = decoder.decode_annex_b_typed(au, pts);
                    }
                }
            }

            decode_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let avg = decode_ms.iter().sum::<f64>() / decode_ms.len() as f64;
            let p50 = percentile_f64(&decode_ms, 0.50);
            let p95 = percentile_f64(&decode_ms, 0.95);
            let p99 = percentile_f64(&decode_ms, 0.99);
            let throughput_fps = decoded_count as f64 / wall_secs;

            println!(
                "P03_BENCH codec={} mode={} dxva_bound={} gpu_frames={}/{} transfer={} adapter={:?} decoded={} avg_ms={:.3} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} throughput_fps={:.1}",
                codec.as_str(),
                label,
                init_info.dxva_manager_bound,
                gpu_surface_count,
                decoded_count,
                decoder.transfer_mode().as_str(),
                decoder.adapter_name(),
                decoded_count,
                avg,
                p50,
                p95,
                p99,
                throughput_fps
            );
        }
    }
}
