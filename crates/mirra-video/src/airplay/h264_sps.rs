//! The iPhone never sends frames out of order, but its H.264 header does not say so. Windows then
//! holds several finished frames back in case an earlier one still comes, which delays the picture.
//! This adds the missing promise (`max_num_reorder_frames = 0`) to the header (H.264 annex E).

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, count: usize) -> Option<u32> {
        (0..count).try_fold(0, |value, _| Some((value << 1) | self.bit()?))
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    fn exp_golomb(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
}

#[derive(Default)]
struct BitWriter {
    data: Vec<u8>,
    len: usize,
}

impl BitWriter {
    fn bits(&mut self, value: u32, count: usize) {
        for shift in (0..count).rev() {
            if self.len.is_multiple_of(8) {
                self.data.push(0);
            }
            let bit = ((value >> shift) & 1) as u8;
            self.data[self.len / 8] |= bit << (7 - self.len % 8);
            self.len += 1;
        }
    }

    fn exp_golomb(&mut self, value: u32) {
        let digits = (value + 1).ilog2() as usize + 1;
        self.bits(0, digits - 1);
        self.bits(value + 1, digits);
    }
}

fn skip_scaling_list(r: &mut BitReader, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            let code = r.exp_golomb()? as i32;
            let delta = if code % 2 == 0 {
                -(code / 2)
            } else {
                code / 2 + 1
            };
            next = (last + delta).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

fn skip_hrd(r: &mut BitReader) -> Option<()> {
    let count = r.exp_golomb()? + 1;
    r.bits(8)?;
    for _ in 0..count {
        r.exp_golomb()?;
        r.exp_golomb()?;
        r.bit()?;
    }
    r.bits(20)?;
    Some(())
}

/// Reads up to `vui_parameters_present_flag` and returns `max_num_ref_frames`.
fn skip_to_vui(r: &mut BitReader) -> Option<u32> {
    let profile = r.bits(8)?;
    r.bits(16)?;
    r.exp_golomb()?;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128].contains(&profile) {
        let chroma = r.exp_golomb()?;
        if chroma == 3 {
            r.bit()?;
        }
        r.exp_golomb()?;
        r.exp_golomb()?;
        r.bit()?;
        if r.flag()? {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if r.flag()? {
                    skip_scaling_list(r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.exp_golomb()?;
    match r.exp_golomb()? {
        0 => {
            r.exp_golomb()?;
        }
        1 => {
            r.bit()?;
            r.exp_golomb()?;
            r.exp_golomb()?;
            for _ in 0..r.exp_golomb()? {
                r.exp_golomb()?;
            }
        }
        _ => {}
    }
    let reference_frames = r.exp_golomb()?;
    r.bit()?;
    r.exp_golomb()?;
    r.exp_golomb()?;
    if !r.flag()? {
        r.bit()?;
    }
    r.bit()?;
    if r.flag()? {
        for _ in 0..4 {
            r.exp_golomb()?;
        }
    }
    Some(reference_frames)
}

/// Reads the VUI up to `bitstream_restriction_flag`.
fn skip_to_restriction(r: &mut BitReader) -> Option<()> {
    if r.flag()? && r.bits(8)? == 255 {
        r.bits(32)?;
    }
    if r.flag()? {
        r.bit()?;
    }
    if r.flag()? {
        r.bits(4)?;
        if r.flag()? {
            r.bits(24)?;
        }
    }
    if r.flag()? {
        r.exp_golomb()?;
        r.exp_golomb()?;
    }
    if r.flag()? {
        r.bits(32)?;
        r.bits(32)?;
        r.bit()?;
    }
    let nal_hrd = r.flag()?;
    if nal_hrd {
        skip_hrd(r)?;
    }
    let vcl_hrd = r.flag()?;
    if vcl_hrd {
        skip_hrd(r)?;
    }
    if nal_hrd || vcl_hrd {
        r.bit()?;
    }
    r.bit()?;
    Some(())
}

/// Returns the same SPS NAL unit with a promise that frames arrive in display order, or `None`
/// when the header cannot be read and must be used as it is.
fn promise_display_order(sps: &[u8]) -> Option<Vec<u8>> {
    let (&header, payload) = sps.split_first()?;
    if header & 0x1F != 7 {
        return None;
    }
    let raw = unescape(payload);

    let mut r = BitReader { data: &raw, pos: 0 };
    let reference_frames = skip_to_vui(&mut r)?;
    let mut w = BitWriter::default();
    let has_vui = r.flag()?;
    if has_vui {
        skip_to_restriction(&mut r)?;
    }
    let kept = if has_vui { r.pos } else { r.pos - 1 };
    let mut copy = BitReader { data: &raw, pos: 0 };
    for _ in 0..kept {
        w.bits(copy.bit()?, 1);
    }
    if !has_vui {
        w.bits(1, 1);
        w.bits(0, 8);
    }
    w.bits(1, 1); // bitstream_restriction_flag
    w.bits(1, 1); // motion_vectors_over_pic_boundaries_flag
    w.exp_golomb(2); // max_bytes_per_pic_denom, the default
    w.exp_golomb(1); // max_bits_per_mb_denom, the default
    w.exp_golomb(16); // log2_max_mv_length_horizontal
    w.exp_golomb(16); // log2_max_mv_length_vertical
    w.exp_golomb(0); // max_num_reorder_frames
    w.exp_golomb(reference_frames.max(1)); // max_dec_frame_buffering
    w.bits(1, 1); // rbsp_stop_one_bit

    let mut out = vec![header];
    out.extend(escape(&w.data));
    Some(out)
}

/// Applies [`promise_display_order`] to the SPS inside Annex-B parameter sets.
pub fn with_display_order_promise(parameter_sets: &[u8]) -> Vec<u8> {
    const START: [u8; 4] = [0, 0, 0, 1];
    let mut starts: Vec<usize> = (0..parameter_sets.len().saturating_sub(3))
        .filter(|&i| parameter_sets[i..i + 4] == START)
        .collect();
    starts.push(parameter_sets.len());

    let mut out = Vec::with_capacity(parameter_sets.len() + 16);
    for pair in starts.windows(2) {
        let nal = &parameter_sets[pair[0] + 4..pair[1]];
        out.extend(START);
        match promise_display_order(nal) {
            Some(sps) => out.extend(sps),
            None => out.extend(nal),
        }
    }
    out
}

fn unescape(payload: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        raw.push(byte);
    }
    raw
}

fn escape(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 4);
    let mut zeros = 0;
    for &byte in raw {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline profile, 640x480, 1 reference frame, no VUI.
    fn plain_sps() -> Vec<u8> {
        let mut w = BitWriter::default();
        w.bits(66, 8);
        w.bits(30, 16);
        for value in [0, 0, 2, 1] {
            w.exp_golomb(value);
        }
        w.bits(0, 1);
        w.exp_golomb(39);
        w.exp_golomb(29);
        w.bits(0b1100, 4);
        w.bits(1, 1);
        let mut sps = vec![0x67];
        sps.extend(escape(&w.data));
        sps
    }

    fn reorder_and_buffering(sps: &[u8]) -> (u32, u32) {
        let raw = unescape(&sps[1..]);
        let mut r = BitReader { data: &raw, pos: 0 };
        skip_to_vui(&mut r).unwrap();
        assert!(r.flag().unwrap());
        skip_to_restriction(&mut r).unwrap();
        assert!(r.flag().unwrap());
        r.bit().unwrap();
        for _ in 0..4 {
            r.exp_golomb().unwrap();
        }
        (r.exp_golomb().unwrap(), r.exp_golomb().unwrap())
    }

    #[test]
    fn adds_the_promise_with_and_without_vui() {
        let once = promise_display_order(&plain_sps()).unwrap();
        assert_eq!(reorder_and_buffering(&once), (0, 1));
        // The result has a VUI, so this takes the other path and must change nothing.
        assert_eq!(promise_display_order(&once).unwrap(), once);
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        assert!(promise_display_order(&[]).is_none());
        assert!(promise_display_order(&[0x68, 1, 2, 3]).is_none());
        assert!(promise_display_order(&[0x67, 100, 0]).is_none());
    }

    #[test]
    fn keeps_the_other_parameter_sets() {
        let mut sets = vec![0, 0, 0, 1];
        sets.extend(plain_sps());
        sets.extend([0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80]);
        let out = with_display_order_promise(&sets);
        assert!(out.ends_with(&[0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80]));
        assert!(out.len() > sets.len());
    }

    #[test]
    fn escaping_round_trips() {
        let raw = [0, 0, 0, 0, 1, 0, 0, 3, 9];
        assert_eq!(unescape(&escape(&raw)), raw);
    }
}
