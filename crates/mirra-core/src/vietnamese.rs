//! Bidirectional-safe Vietnamese Unicode -> VNI / Telex HID keystroke transcoding.
//!
//! Sending VNI or Telex ASCII sequences over CoreDevice `IndigoHidClient` lets iOS's
//! native Vietnamese hardware keyboard compose diacritics directly without touching
//! `com.apple.coredevice.pasteboardservice` (`dtpasteboardd`), avoiding iOS 16+
//! `"<App> wants to paste from dtpasteboardd"` privacy prompts on every accented keystroke.

use crate::config::VietnameseInputMode;

/// Maps all 134 precomposed Vietnamese accented characters (67 lowercase + 67 uppercase)
/// to their standard VNI ASCII keystroke sequences (`1..5` tones, `6` circumflex,
/// `7` horn, `8` breve, `9` stroke).
pub fn vietnamese_char_to_vni(ch: char) -> Option<&'static str> {
    match ch {
        // Lowercase a / ă / â
        'á' => Some("a1"),
        'à' => Some("a2"),
        'ả' => Some("a3"),
        'ã' => Some("a4"),
        'ạ' => Some("a5"),
        'â' => Some("a6"),
        'ấ' => Some("a61"),
        'ầ' => Some("a62"),
        'ẩ' => Some("a63"),
        'ẫ' => Some("a64"),
        'ậ' => Some("a65"),
        'ă' => Some("a8"),
        'ắ' => Some("a81"),
        'ằ' => Some("a82"),
        'ẳ' => Some("a83"),
        'ẵ' => Some("a84"),
        'ặ' => Some("a85"),
        // Lowercase e / ê
        'é' => Some("e1"),
        'è' => Some("e2"),
        'ẻ' => Some("e3"),
        'ẽ' => Some("e4"),
        'ẹ' => Some("e5"),
        'ê' => Some("e6"),
        'ế' => Some("e61"),
        'ề' => Some("e62"),
        'ể' => Some("e63"),
        'ễ' => Some("e64"),
        'ệ' => Some("e65"),
        // Lowercase i
        'í' => Some("i1"),
        'ì' => Some("i2"),
        'ỉ' => Some("i3"),
        'ĩ' => Some("i4"),
        'ị' => Some("i5"),
        // Lowercase o / ô / ơ
        'ó' => Some("o1"),
        'ò' => Some("o2"),
        'ỏ' => Some("o3"),
        'õ' => Some("o4"),
        'ọ' => Some("o5"),
        'ô' => Some("o6"),
        'ố' => Some("o61"),
        'ồ' => Some("o62"),
        'ổ' => Some("o63"),
        'ỗ' => Some("o64"),
        'ộ' => Some("o65"),
        'ơ' => Some("o7"),
        'ớ' => Some("o71"),
        'ờ' => Some("o72"),
        'ở' => Some("o73"),
        'ỡ' => Some("o74"),
        'ợ' => Some("o75"),
        // Lowercase u / ư
        'ú' => Some("u1"),
        'ù' => Some("u2"),
        'ủ' => Some("u3"),
        'ũ' => Some("u4"),
        'ụ' => Some("u5"),
        'ư' => Some("u7"),
        'ứ' => Some("u71"),
        'ừ' => Some("u72"),
        'ử' => Some("u73"),
        'ữ' => Some("u74"),
        'ự' => Some("u75"),
        // Lowercase y & đ
        'ý' => Some("y1"),
        'ỳ' => Some("y2"),
        'ỷ' => Some("y3"),
        'ỹ' => Some("y4"),
        'ỵ' => Some("y5"),
        'đ' => Some("d9"),

        // Uppercase A / Ă / Â
        'Á' => Some("A1"),
        'À' => Some("A2"),
        'Ả' => Some("A3"),
        'Ã' => Some("A4"),
        'Ạ' => Some("A5"),
        'Â' => Some("A6"),
        'Ấ' => Some("A61"),
        'Ầ' => Some("A62"),
        'Ẩ' => Some("A63"),
        'Ẫ' => Some("A64"),
        'Ậ' => Some("A65"),
        'Ă' => Some("A8"),
        'Ắ' => Some("A81"),
        'Ằ' => Some("A82"),
        'Ẳ' => Some("A83"),
        'Ẵ' => Some("A84"),
        'Ặ' => Some("A85"),
        // Uppercase E / Ê
        'É' => Some("E1"),
        'È' => Some("E2"),
        'Ẻ' => Some("E3"),
        'Ẽ' => Some("E4"),
        'Ẹ' => Some("E5"),
        'Ê' => Some("E6"),
        'Ế' => Some("E61"),
        'Ề' => Some("E62"),
        'Ể' => Some("E63"),
        'Ễ' => Some("E64"),
        'Ệ' => Some("E65"),
        // Uppercase I
        'Í' => Some("I1"),
        'Ì' => Some("I2"),
        'Ỉ' => Some("I3"),
        'Ĩ' => Some("I4"),
        'Ị' => Some("I5"),
        // Uppercase O / Ô / Ơ
        'Ó' => Some("O1"),
        'Ò' => Some("O2"),
        'Ỏ' => Some("O3"),
        'Õ' => Some("O4"),
        'Ọ' => Some("O5"),
        'Ô' => Some("O6"),
        'Ố' => Some("O61"),
        'Ồ' => Some("O62"),
        'Ổ' => Some("O63"),
        'Ỗ' => Some("O64"),
        'Ộ' => Some("O65"),
        'Ơ' => Some("O7"),
        'Ớ' => Some("O71"),
        'Ờ' => Some("O72"),
        'Ở' => Some("O73"),
        'Ỡ' => Some("O74"),
        'Ợ' => Some("O75"),
        // Uppercase U / Ư
        'Ú' => Some("U1"),
        'Ù' => Some("U2"),
        'Ủ' => Some("U3"),
        'Ũ' => Some("U4"),
        'Ụ' => Some("U5"),
        'Ư' => Some("U7"),
        'Ứ' => Some("U71"),
        'Ừ' => Some("U72"),
        'Ử' => Some("U73"),
        'Ữ' => Some("U74"),
        'Ự' => Some("U75"),
        // Uppercase Y & Đ
        'Ý' => Some("Y1"),
        'Ỳ' => Some("Y2"),
        'Ỷ' => Some("Y3"),
        'Ỹ' => Some("Y4"),
        'Ỵ' => Some("Y5"),
        'Đ' => Some("D9"),
        _ => None,
    }
}

/// Maps all 134 precomposed Vietnamese accented characters (67 lowercase + 67 uppercase)
/// to their standard Telex ASCII keystroke sequences.
pub fn vietnamese_char_to_telex(ch: char) -> Option<&'static str> {
    match ch {
        // Lowercase a / ă / â
        'á' => Some("as"),
        'à' => Some("af"),
        'ả' => Some("ar"),
        'ã' => Some("ax"),
        'ạ' => Some("aj"),
        'â' => Some("aa"),
        'ấ' => Some("aas"),
        'ầ' => Some("aaf"),
        'ẩ' => Some("aar"),
        'ẫ' => Some("aax"),
        'ậ' => Some("aaj"),
        'ă' => Some("aw"),
        'ắ' => Some("aws"),
        'ằ' => Some("awf"),
        'ẳ' => Some("awr"),
        'ẵ' => Some("awx"),
        'ặ' => Some("awj"),
        // Lowercase e / ê
        'é' => Some("es"),
        'è' => Some("ef"),
        'ẻ' => Some("er"),
        'ẽ' => Some("ex"),
        'ẹ' => Some("ej"),
        'ê' => Some("ee"),
        'ế' => Some("ees"),
        'ề' => Some("eef"),
        'ể' => Some("eer"),
        'ễ' => Some("eex"),
        'ệ' => Some("eej"),
        // Lowercase i
        'í' => Some("is"),
        'ì' => Some("if"),
        'ỉ' => Some("ir"),
        'ĩ' => Some("ix"),
        'ị' => Some("ij"),
        // Lowercase o / ô / ơ
        'ó' => Some("os"),
        'ò' => Some("of"),
        'ỏ' => Some("or"),
        'õ' => Some("ox"),
        'ọ' => Some("oj"),
        'ô' => Some("oo"),
        'ố' => Some("oos"),
        'ồ' => Some("oof"),
        'ổ' => Some("oor"),
        'ỗ' => Some("oox"),
        'ộ' => Some("ooj"),
        'ơ' => Some("ow"),
        'ớ' => Some("ows"),
        'ờ' => Some("owf"),
        'ở' => Some("owr"),
        'ỡ' => Some("owx"),
        'ợ' => Some("owj"),
        // Lowercase u / ư
        'ú' => Some("us"),
        'ù' => Some("uf"),
        'ủ' => Some("ur"),
        'ũ' => Some("ux"),
        'ụ' => Some("uj"),
        'ư' => Some("uw"),
        'ứ' => Some("uws"),
        'ừ' => Some("uwf"),
        'ử' => Some("uwr"),
        'ữ' => Some("uwx"),
        'ự' => Some("uwj"),
        // Lowercase y & đ
        'ý' => Some("ys"),
        'ỳ' => Some("yf"),
        'ỷ' => Some("yr"),
        'ỹ' => Some("yx"),
        'ỵ' => Some("yj"),
        'đ' => Some("dd"),

        // Uppercase A / Ă / Â
        'Á' => Some("As"),
        'À' => Some("Af"),
        'Ả' => Some("Ar"),
        'Ã' => Some("Ax"),
        'Ạ' => Some("Aj"),
        'Â' => Some("Aa"),
        'Ấ' => Some("Aas"),
        'Ầ' => Some("Aaf"),
        'Ẩ' => Some("Aar"),
        'Ẫ' => Some("Aax"),
        'Ậ' => Some("Aaj"),
        'Ă' => Some("Aw"),
        'Ắ' => Some("Aws"),
        'Ằ' => Some("Awf"),
        'Ẳ' => Some("Awr"),
        'Ẵ' => Some("Awx"),
        'Ặ' => Some("Awj"),
        // Uppercase E / Ê
        'É' => Some("Es"),
        'È' => Some("Ef"),
        'Ẻ' => Some("Er"),
        'Ẽ' => Some("Ex"),
        'Ẹ' => Some("Ej"),
        'Ê' => Some("Ee"),
        'Ế' => Some("Ees"),
        'Ề' => Some("Eef"),
        'Ể' => Some("Eer"),
        'Ễ' => Some("Eex"),
        'Ệ' => Some("Eej"),
        // Uppercase I
        'Í' => Some("Is"),
        'Ì' => Some("If"),
        'Ỉ' => Some("Ir"),
        'Ĩ' => Some("Ix"),
        'Ị' => Some("Ij"),
        // Uppercase O / Ô / Ơ
        'Ó' => Some("Os"),
        'Ò' => Some("Of"),
        'Ỏ' => Some("Or"),
        'Õ' => Some("Ox"),
        'Ọ' => Some("Oj"),
        'Ô' => Some("Oo"),
        'Ố' => Some("Oos"),
        'Ồ' => Some("Oof"),
        'Ổ' => Some("Oor"),
        'Ỗ' => Some("Oox"),
        'Ộ' => Some("Ooj"),
        'Ơ' => Some("Ow"),
        'Ớ' => Some("Ows"),
        'Ờ' => Some("Owf"),
        'Ở' => Some("Owr"),
        'Ỡ' => Some("Owx"),
        'Ợ' => Some("Owj"),
        // Uppercase U / Ư
        'Ú' => Some("Us"),
        'Ù' => Some("Uf"),
        'Ủ' => Some("Ur"),
        'Ũ' => Some("Ux"),
        'Ụ' => Some("Uj"),
        'Ư' => Some("Uw"),
        'Ứ' => Some("Uws"),
        'Ừ' => Some("Uwf"),
        'Ử' => Some("Uwr"),
        'Ữ' => Some("Uwx"),
        'Ự' => Some("Uwj"),
        // Uppercase Y & Đ
        'Ý' => Some("Ys"),
        'Ỳ' => Some("Yf"),
        'Ỷ' => Some("Yr"),
        'Ỹ' => Some("Yx"),
        'Ỵ' => Some("Yj"),
        'Đ' => Some("Dd"),
        _ => None,
    }
}

/// Converts a single Vietnamese accented character to ASCII keystrokes for the active mode.
/// Returns `None` in `Pasteboard` mode or for non-Vietnamese characters.
pub fn vietnamese_char_for_mode(ch: char, mode: VietnameseInputMode) -> Option<&'static str> {
    match mode {
        VietnameseInputMode::Vni => vietnamese_char_to_vni(ch),
        VietnameseInputMode::Telex => vietnamese_char_to_telex(ch),
        VietnameseInputMode::Pasteboard => None,
    }
}

/// USB HID keyboard usage of a US-ASCII character, and whether Shift must be held.
pub fn char_to_hid_usage(ch: char) -> Option<(u8, bool)> {
    match ch {
        'a'..='z' => Some((0x04 + (ch as u8 - b'a'), false)),
        'A'..='Z' => Some((0x04 + (ch as u8 - b'A'), true)),
        '1'..='9' => Some((0x1E + (ch as u8 - b'1'), false)),
        '0' => Some((0x27, false)),
        '\n' | '\r' => Some((0x28, false)),
        '\u{0008}' => Some((0x2A, false)),
        '\t' => Some((0x2B, false)),
        ' ' => Some((0x2C, false)),
        '-' => Some((0x2D, false)),
        '_' => Some((0x2D, true)),
        '=' => Some((0x2E, false)),
        '+' => Some((0x2E, true)),
        '[' => Some((0x2F, false)),
        '{' => Some((0x2F, true)),
        ']' => Some((0x30, false)),
        '}' => Some((0x30, true)),
        '\\' => Some((0x31, false)),
        '|' => Some((0x31, true)),
        ';' => Some((0x33, false)),
        ':' => Some((0x33, true)),
        '\'' => Some((0x34, false)),
        '"' => Some((0x34, true)),
        '`' => Some((0x35, false)),
        '~' => Some((0x35, true)),
        ',' => Some((0x36, false)),
        '<' => Some((0x36, true)),
        '.' => Some((0x37, false)),
        '>' => Some((0x37, true)),
        '/' => Some((0x38, false)),
        '?' => Some((0x38, true)),
        '!' => Some((0x1E, true)),
        '@' => Some((0x1F, true)),
        '#' => Some((0x20, true)),
        '$' => Some((0x21, true)),
        '%' => Some((0x22, true)),
        '^' => Some((0x23, true)),
        '&' => Some((0x24, true)),
        '*' => Some((0x25, true)),
        '(' => Some((0x26, true)),
        ')' => Some((0x27, true)),
        _ => None,
    }
}

/// Keys that make the iPhone's search find `text`, an app name or a web address.
///
/// The Telex keyboard would turn "Facebook" into "Facebôk". When only a few letters follow such a
/// spot they are left out, because the search needs no complete name. Otherwise the letter is
/// typed once more, which takes the change back.
pub fn search_keys(text: &str, mode: VietnameseInputMode) -> String {
    const ENOUGH: usize = 4;
    const FEW: usize = 3;
    let letters: Vec<char> = text.trim().to_lowercase().chars().collect();
    let mut keys = String::new();
    let mut word = String::new();
    let mut is_plain_word = false;
    for (i, &letter) in letters.iter().enumerate() {
        if let Some(composed) = vietnamese_char_for_mode(letter, mode) {
            keys.push_str(composed);
            word.push(letter);
            continue;
        }
        if char_to_hid_usage(letter).is_none() || letter.is_control() {
            continue;
        }
        if !letter.is_alphanumeric() {
            word.clear();
            is_plain_word = false;
        } else if !is_plain_word && changes_word(&word, letter, mode) {
            let rest = &letters[i..];
            if i >= ENOUGH && rest.len() <= FEW && rest.iter().all(|c| c.is_alphanumeric()) {
                break;
            }
            keys.push(letter);
            // The keyboard leaves the rest of the word alone after that.
            is_plain_word = true;
        }
        keys.push(letter);
        if letter.is_alphanumeric() {
            word.push(letter);
        }
    }
    keys
}

/// Whether the iPhone's keyboard takes `key` as a mark for the letters typed before it.
fn changes_word(word: &str, key: char, mode: VietnameseInputMode) -> bool {
    let has_vowel = word
        .chars()
        .any(|c| "aeiouy".contains(c) || !c.is_ascii() && c != 'đ');
    match mode {
        VietnameseInputMode::Telex => match key {
            's' | 'f' | 'r' | 'x' | 'j' => has_vowel,
            'a' | 'e' | 'o' | 'd' => word.ends_with(key),
            'w' => word.is_empty() || word.ends_with(['a', 'o', 'u']),
            _ => false,
        },
        VietnameseInputMode::Vni => match key {
            '1'..='8' => has_vowel,
            '9' => word.contains('d'),
            _ => false,
        },
        VietnameseInputMode::Pasteboard => false,
    }
}

/// Returns `true` if every character in `text` can be represented purely via US-ASCII HID
/// keycodes or Vietnamese VNI/Telex transcoding (no emoji / CJK / exotic Unicode).
pub fn is_hid_transcodable_text(text: &str) -> bool {
    text.chars().all(|ch| {
        matches!(ch, '\u{0008}' | '\t' | '\n' | '\r' | ' '..='~')
            || vietnamese_char_to_vni(ch).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_134_VIETNAMESE: &str =
        "áàảãạâấầẩẫậăắằẳẵặéèẻẽẹêếềểễệíìỉĩịóòỏõọôốồổỗộơớờởỡợúùủũụưứừửữựýỳỷỹỵđ\
ÁÀẢÃẠÂẤẦẨẪẬĂẮẰẲẴẶÉÈẺẼẸÊẾỀỂỄỆÍÌỈĨỊÓÒỎÕỌÔỐỒỔỖỘƠỚỜỞỠỢÚÙỦŨỤƯỨỪỬỮỰÝỲỶỸỴĐ";

    #[test]
    fn app_names_survive_the_telex_keyboard() {
        let keys = |name| search_keys(name, VietnameseInputMode::Telex);
        // Nothing to change.
        assert_eq!(keys("Zalo"), "zalo");
        assert_eq!(keys(" YouTube "), "youtube");
        assert_eq!(keys("MB Bank"), "mb bank");
        // Long enough without the last letters.
        assert_eq!(keys("Facebook"), "facebo");
        assert_eq!(keys("Shopee"), "shope");
        assert_eq!(keys("Google Maps"), "gooogle map");
        // Typed twice, then left alone.
        assert_eq!(keys("Messenger"), "messsenger");
        assert_eq!(keys("Instagram"), "insstagram");
        assert_eq!(keys("WhatsApp"), "wwhatsapp");
        // Vietnamese names are composed on purpose.
        assert_eq!(keys("Tin nhắn"), "tin nhawsn");
    }

    #[test]
    fn web_addresses_are_typed_as_they_are() {
        let address = "http://192.168.1.5:47110/bcghkmnpqtv2";
        for mode in [VietnameseInputMode::Telex, VietnameseInputMode::Vni] {
            assert_eq!(search_keys(address, mode), address);
        }
        assert_eq!(search_keys("Mp3 🎵", VietnameseInputMode::Vni), "mp3 ");
        assert_eq!(search_keys("Zing3", VietnameseInputMode::Vni), "zing");
    }

    #[test]
    fn covers_all_134_vietnamese_characters_in_both_vni_and_telex() {
        assert_eq!(ALL_134_VIETNAMESE.chars().count(), 134);
        for ch in ALL_134_VIETNAMESE.chars() {
            let vni = vietnamese_char_to_vni(ch).expect("must have VNI mapping");
            let telex = vietnamese_char_to_telex(ch).expect("must have Telex mapping");
            assert!(vni.is_ascii() && !vni.is_empty());
            assert!(telex.is_ascii() && !telex.is_empty());
            assert!(vietnamese_char_for_mode(ch, VietnameseInputMode::Pasteboard).is_none());
        }
    }

    #[test]
    fn transcodes_common_vietnamese_words_accurately() {
        let to_mode = |s: &str, mode: VietnameseInputMode| -> String {
            let mut out = String::new();
            for ch in s.chars() {
                if let Some(seq) = vietnamese_char_for_mode(ch, mode) {
                    out.push_str(seq);
                } else {
                    out.push(ch);
                }
            }
            out
        };

        assert_eq!(
            to_mode("tiếng việt được", VietnameseInputMode::Vni),
            "tie61ng vie65t d9u7o75c"
        );
        assert_eq!(
            to_mode("tiếng việt được", VietnameseInputMode::Telex),
            "tieesng vieejt dduwowjc"
        );
        assert_eq!(to_mode("VIỆT NAM", VietnameseInputMode::Vni), "VIE65T NAM");
        assert_eq!(to_mode("ĐỒNG", VietnameseInputMode::Vni), "D9O62NG");
        assert_eq!(to_mode("ĐỒNG", VietnameseInputMode::Telex), "DdOofNG");
    }

    #[test]
    fn detects_hid_transcodable_vs_emoji_and_cjk_text() {
        assert!(is_hid_transcodable_text("Xin chào Việt Nam 123!\n"));
        assert!(!is_hid_transcodable_text("Xin chào 😀"));
        assert!(!is_hid_transcodable_text("日本語"));
    }
}
