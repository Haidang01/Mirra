use sha2::{Digest, Sha512};

/// Types of the NAL units in an AirPlay packet. The complete picture need not be the first one.
pub fn nal_types(avcc: &[u8], is_hevc: bool) -> impl Iterator<Item = u8> + '_ {
    let mut rest = avcc;
    std::iter::from_fn(move || {
        let (length, tail) = rest.split_first_chunk::<4>()?;
        let (unit, tail) = tail.split_at_checked(u32::from_be_bytes(*length) as usize)?;
        rest = tail;
        let first = *unit.first()?;
        Some(if is_hevc {
            (first >> 1) & 0x3F
        } else {
            first & 0x1F
        })
    })
}

/// Converts AirPlay AVCC/HVCC 4-byte length-prefixed NAL units (`[u32_be len][nal]...`) into
/// standard Annex-B start-code NAL units (`00 00 00 01 [nal]...`) into a reusable output buffer.
pub fn avcc_to_annex_b_into(avcc: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(avcc.len() + 16);
    let mut i = 0usize;
    while i + 4 <= avcc.len() {
        let len = u32::from_be_bytes([avcc[i], avcc[i + 1], avcc[i + 2], avcc[i + 3]]) as usize;
        i += 4;
        if len == 0 || i + len > avcc.len() {
            break;
        }
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        out.extend_from_slice(&avcc[i..i + len]);
        i += len;
    }
}

/// Converts AirPlay AVCC/HVCC 4-byte length-prefixed NAL units (`[u32_be len][nal]...`) into
/// standard Annex-B start-code NAL units (`00 00 00 01 [nal]...`) expected by Windows Media Foundation.
pub fn avcc_to_annex_b(avcc: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(avcc.len() + 16);
    avcc_to_annex_b_into(avcc, &mut out);
    out
}

/// Parses an AirPlay AVCDecoderConfigurationRecord (`avcC`) into Annex-B SPS + PPS NAL units.
pub fn parse_avcc_sps_pps(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if record.len() < 7 {
        return out;
    }
    let num_sps = (record[5] & 0x1F) as usize;
    let mut pos = 6usize;
    for _ in 0..num_sps {
        if pos + 2 > record.len() {
            return out;
        }
        let sps_len = u16::from_be_bytes([record[pos], record[pos + 1]]) as usize;
        pos += 2;
        if pos + sps_len > record.len() {
            return out;
        }
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        out.extend_from_slice(&record[pos..pos + sps_len]);
        pos += sps_len;
    }
    if pos >= record.len() {
        return out;
    }
    let num_pps = record[pos] as usize;
    pos += 1;
    for _ in 0..num_pps {
        if pos + 2 > record.len() {
            break;
        }
        let pps_len = u16::from_be_bytes([record[pos], record[pos + 1]]) as usize;
        pos += 2;
        if pos + pps_len > record.len() {
            break;
        }
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
        out.extend_from_slice(&record[pos..pos + pps_len]);
        pos += pps_len;
    }
    out
}

/// Parses an ISO/IEC 14496-15 HEVCDecoderConfigurationRecord (`hvcC`) into Annex-B VPS/SPS/PPS NALs.
pub fn parse_hvcc_vps_sps_pps(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if record.len() < 23 {
        return out;
    }
    let num_arrays = record[22] as usize;
    let mut pos = 23usize;
    for _ in 0..num_arrays {
        if pos + 3 > record.len() {
            break;
        }
        let num_nalus = u16::from_be_bytes([record[pos + 1], record[pos + 2]]) as usize;
        pos += 3;
        for _ in 0..num_nalus {
            if pos + 2 > record.len() {
                return out;
            }
            let len = u16::from_be_bytes([record[pos], record[pos + 1]]) as usize;
            pos += 2;
            if pos + len > record.len() {
                return out;
            }
            out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            out.extend_from_slice(&record[pos..pos + len]);
            pos += len;
        }
    }
    out
}

/// Derives the AirPlay Mirroring AES-128-CTR key and IV from the FairPlay AES key & stream ID.
pub fn derive_mirror_aes_key_iv(
    fairplay_key: &[u8; 16],
    stream_conn_id: u64,
) -> ([u8; 16], [u8; 16]) {
    let mut h_key = Sha512::new();
    h_key.update(format!("AirPlayStreamKey{stream_conn_id}").as_bytes());
    h_key.update(fairplay_key);
    let key_digest = h_key.finalize();

    let mut h_iv = Sha512::new();
    h_iv.update(format!("AirPlayStreamIV{stream_conn_id}").as_bytes());
    h_iv.update(fairplay_key);
    let iv_digest = h_iv.finalize();

    let mut key = [0u8; 16];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&key_digest[..16]);
    iv.copy_from_slice(&iv_digest[..16]);
    (key, iv)
}

pub(super) fn parse_mac_bytes(mac: &str) -> [u8; 6] {
    let mut out = [0x58, 0x55, 0xCA, 0x1A, 0xE2, 0x88];
    let parts: Vec<u8> = mac
        .split(':')
        .filter_map(|p| u8::from_str_radix(p.trim(), 16).ok())
        .collect();
    if parts.len() == 6 {
        out.copy_from_slice(&parts);
    }
    out
}
