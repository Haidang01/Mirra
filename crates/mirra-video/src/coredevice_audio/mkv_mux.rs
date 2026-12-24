fn ebml_vint_size(val: usize) -> Vec<u8> {
    if val < 0x7F {
        vec![0x80 | (val as u8)]
    } else if val < 0x3FFF {
        vec![0x40 | ((val >> 8) as u8), (val & 0xFF) as u8]
    } else if val < 0x1F_FFFF {
        vec![
            0x20 | ((val >> 16) as u8),
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    } else {
        vec![
            0x10 | ((val >> 24) as u8),
            ((val >> 16) & 0xFF) as u8,
            ((val >> 8) & 0xFF) as u8,
            (val & 0xFF) as u8,
        ]
    }
}

fn ebml_element(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let sz = ebml_vint_size(payload.len());
    let mut out = Vec::with_capacity(id.len() + sz.len() + payload.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&sz);
    out.extend_from_slice(payload);
    out
}

fn ebml_uint_bytes(val: u64) -> Vec<u8> {
    if val == 0 {
        return vec![0];
    }
    let be = val.to_be_bytes();
    let first = be.iter().position(|&b| b != 0).unwrap_or(7);
    be[first..].to_vec()
}

pub(crate) fn build_mkv_header(
    sample_rate_hz: u32,
    channels: u16,
    codec_private: &[u8],
) -> Vec<u8> {
    let mut ebml_body = Vec::new();
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0x86], &[1]));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0xF7], &[1]));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0xF2], &[4]));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0xF3], &[8]));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0x82], b"matroska"));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0x87], &[4]));
    ebml_body.extend_from_slice(&ebml_element(&[0x42, 0x85], &[2]));
    let ebml_hdr = ebml_element(&[0x1A, 0x45, 0xDF, 0xA3], &ebml_body);

    let mut info_body = Vec::new();
    info_body.extend_from_slice(&ebml_element(
        &[0x2A, 0xD7, 0xB1],
        &ebml_uint_bytes(1_000_000),
    ));
    info_body.extend_from_slice(&ebml_element(&[0x4D, 0x80], b"mirra-audio"));
    let info = ebml_element(&[0x15, 0x49, 0xA9, 0x66], &info_body);

    let mut audio_body = Vec::new();
    audio_body.extend_from_slice(&ebml_element(
        &[0xB5],
        &(sample_rate_hz as f64).to_be_bytes(),
    ));
    audio_body.extend_from_slice(&ebml_element(&[0x9F], &ebml_uint_bytes(channels as u64)));
    let audio = ebml_element(&[0xE1], &audio_body);

    let mut track_entry_body = Vec::new();
    track_entry_body.extend_from_slice(&ebml_element(&[0xD7], &[1]));
    track_entry_body.extend_from_slice(&ebml_element(&[0x73, 0xC5], &[1]));
    track_entry_body.extend_from_slice(&ebml_element(&[0x83], &[2]));
    track_entry_body.extend_from_slice(&ebml_element(&[0x86], b"A_AAC"));
    track_entry_body.extend_from_slice(&ebml_element(&[0x63, 0xA2], codec_private));
    track_entry_body.extend_from_slice(&audio);
    let track_entry = ebml_element(&[0xAE], &track_entry_body);
    let tracks = ebml_element(&[0x16, 0x54, 0xAE, 0x6B], &track_entry);

    let mut out = Vec::with_capacity(ebml_hdr.len() + 12 + info.len() + tracks.len());
    out.extend_from_slice(&ebml_hdr);
    out.extend_from_slice(&[0x18, 0x53, 0x80, 0x67]);
    out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    out.extend_from_slice(&info);
    out.extend_from_slice(&tracks);
    out
}

pub(crate) fn build_mkv_cluster_header(timestamp_ms: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75]);
    out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    out.extend_from_slice(&ebml_element(&[0xE7], &ebml_uint_bytes(timestamp_ms)));
    out
}

pub(crate) fn build_mkv_simple_block(track_num: u8, rel_ts_ms: i16, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(0x80 | (track_num & 0x7F));
    body.extend_from_slice(&rel_ts_ms.to_be_bytes());
    body.push(0x80);
    body.extend_from_slice(payload);
    ebml_element(&[0xA3], &body)
}
