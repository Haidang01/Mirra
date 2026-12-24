//! Tests for the bundled FFmpeg HEVC decoder. They need `mirra_ffmpeg.dll`, so run them with
//! `MIRRA_LIBAVCODEC_DIR` set to its folder and `-- --ignored`.

use mirra_video::hevc::FFMPEG_READY_CODE;
use mirra_video::{
    probe_hevc_decoder, DecodedNv12Frame, FfmpegHevcDecoder, HevcDecoder, LibavcodecEldDecoder,
    COREDEVICE_AAC_ELD_48K_ASC,
};

/// Two self-contained 64x64 pictures, both filled with Y=180 U=128 V=128.
///
/// The shared sample ends each slice with `FF C0`, which starts the arithmetic decoder at 511.
/// HEVC (9.3.2.5) forbids 510 and 511 there, and FFmpeg then drops the last block. `FE 01` is the
/// valid "end of slice" ending, so it is swapped in here.
fn access_units() -> Vec<Vec<u8>> {
    let mut sample =
        include_bytes!("../../../tests/fixtures/media/synthetic_64x64_hevc.h265").to_vec();
    let mut patched = 0;
    for i in 0..sample.len() - 3 {
        if sample[i..i + 4] == [0x80, 0x80, 0xFF, 0xC0] {
            sample[i + 2..i + 4].copy_from_slice(&[0xFE, 0x01]);
            patched += 1;
        }
    }
    assert_eq!(patched, 2);

    let vps = [0u8, 0, 0, 1, 0x40];
    let mut starts: Vec<usize> = (0..sample.len() - vps.len())
        .filter(|&i| sample[i..i + vps.len()] == vps)
        .collect();
    starts.push(sample.len());
    starts
        .windows(2)
        .map(|w| sample[w[0]..w[1]].to_vec())
        .collect()
}

fn assert_expected_picture(frame: &DecodedNv12Frame) {
    assert_eq!((frame.width, frame.height), (64, 64));
    assert_eq!(frame.stride, 256);
    let stride = frame.stride as usize;
    assert_eq!(frame.nv12_data.len(), stride * 96);
    for (row, line) in frame.nv12_data.as_slice().chunks_exact(stride).enumerate() {
        let expected = if row < 64 { 180 } else { 128 };
        assert!(
            line[..64].iter().all(|&b| b == expected),
            "row {row} is not {expected}"
        );
    }
}

#[test]
#[ignore = "needs mirra_ffmpeg.dll"]
fn decodes_each_access_unit_without_delay() {
    let units = access_units();
    assert_eq!(units.len(), 2);
    let mut decoder = FfmpegHevcDecoder::open().unwrap();
    for (i, unit) in units.iter().cycle().take(20).enumerate() {
        let frame = decoder
            .decode_annex_b(unit, i as i64 * 166_667)
            .unwrap()
            .expect("one picture per access unit");
        assert_expected_picture(&frame);
    }
}

#[test]
#[ignore = "needs mirra_ffmpeg.dll"]
fn recovers_after_corrupt_input_and_flush() {
    let units = access_units();
    let mut decoder = FfmpegHevcDecoder::open().unwrap();
    let mut state = 0x2545_F491u32;
    for round in 0..200 {
        let mut broken = units[round % 2].to_vec();
        broken.truncate(broken.len() - (round * 31) % broken.len().max(1));
        for _ in 0..8 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if !broken.is_empty() {
                let at = state as usize % broken.len();
                broken[at] ^= (state >> 24) as u8;
            }
        }
        let _ = decoder.decode_annex_b(&broken, round as i64);
    }
    decoder.flush();
    let frame = decoder.decode_annex_b(&units[0], 0).unwrap().unwrap();
    assert_expected_picture(&frame);
}

#[test]
#[ignore = "needs mirra_ffmpeg.dll"]
fn skips_dependent_pictures_until_a_random_access_point() {
    let mut decoder = FfmpegHevcDecoder::open().unwrap();
    let dependent = [0, 0, 0, 1, 0x02, 0x01, 0xD0, 0x10];
    assert!(decoder.decode_annex_b(&dependent, 0).unwrap().is_none());
    let frame = decoder.decode_annex_b(&access_units()[0], 1).unwrap();
    assert_expected_picture(&frame.unwrap());
}

#[test]
#[ignore = "needs mirra_ffmpeg.dll"]
fn ffmpeg_is_preferred_and_reported_by_the_probe() {
    let (decoder, _) = HevcDecoder::open(1179, 2556, true).unwrap();
    assert!(matches!(decoder, HevcDecoder::Ffmpeg(_)));
    let report = probe_hevc_decoder();
    assert_eq!(report.reason_code, FFMPEG_READY_CODE);
}

#[test]
#[ignore = "needs mirra_ffmpeg.dll"]
fn same_dll_decodes_coredevice_audio() {
    let silence = [0x00u8, 0x68, 0x34, 0x00];
    let mut decoder = LibavcodecEldDecoder::open(&COREDEVICE_AAC_ELD_48K_ASC, 48_000, 2).unwrap();
    let mut pcm = Vec::new();
    assert_eq!(
        decoder.decode_au_f32(&silence, &mut pcm).unwrap(),
        (48_000, 2)
    );
    assert_eq!(pcm.len(), 960);
}
