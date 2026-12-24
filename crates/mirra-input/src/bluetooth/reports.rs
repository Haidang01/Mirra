//! HID report map and input reports: relative mouse, two-finger touch screen, consumer keys and
//! keyboard.
//!
//! Ported from IceScreen Touch (`HidReports.cs`), Copyright (c) 2026 Shin-plaster, MIT License.
//! See `LICENSE-IceScreenTouch`. The iPhone caches this map: after changing it, the PC has to be
//! forgotten on the iPhone and paired again.

/// Largest value of the touch axes; `0..=AXIS_MAX` spans the whole screen.
pub const AXIS_MAX: u16 = 10_000;

pub const MOUSE_REPORT: u8 = 1;
pub const TOUCH_REPORT: u8 = 2;
pub const CONSUMER_REPORT: u8 = 3;
pub const KEYBOARD_REPORT: u8 = 4;

/// HID Information: version 1.11, no country, normally connectable.
pub const HID_INFORMATION: [u8; 4] = [0x11, 0x01, 0x00, 0x02];

const MOUSE: &[u8] = &[
    0x05,
    0x01,
    0x09,
    0x02,
    0xA1,
    0x01, // Generic Desktop / Mouse / Application
    0x85,
    MOUSE_REPORT,
    0x09,
    0x01,
    0xA1,
    0x00, // Report ID, Pointer, Physical
    0x05,
    0x09,
    0x19,
    0x01,
    0x29,
    0x03,
    0x15,
    0x00,
    0x25,
    0x01, // 3 buttons
    0x95,
    0x03,
    0x75,
    0x01,
    0x81,
    0x02,
    0x95,
    0x01,
    0x75,
    0x05,
    0x81,
    0x03, // + padding
    0x05,
    0x01,
    0x09,
    0x30,
    0x09,
    0x31,
    0x09,
    0x38, // X, Y, wheel
    0x15,
    0x81,
    0x25,
    0x7F,
    0x75,
    0x08,
    0x95,
    0x03,
    0x81,
    0x06, // -127..127, relative
    0xC0,
    0xC0,
];

const TOUCH_HEADER: &[u8] = &[0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01, 0x85, TOUCH_REPORT];

const FINGER: &[u8] = &[
    0x05,
    0x0D,
    0x09,
    0x22,
    0xA1,
    0x02, // Digitizer / Finger / Logical
    0x09,
    0x42,
    0x15,
    0x00,
    0x25,
    0x01,
    0x75,
    0x01,
    0x95,
    0x01,
    0x81,
    0x02, // tip switch
    0x75,
    0x07,
    0x95,
    0x01,
    0x81,
    0x03, // padding
    0x09,
    0x51,
    0x75,
    0x08,
    0x95,
    0x01,
    0x15,
    0x00,
    0x26,
    0xFF,
    0x00,
    0x81,
    0x02, // contact id
    0x05,
    0x01,
    0x09,
    0x30,
    0x15,
    0x00, // X
    0x26,
    (AXIS_MAX & 0xFF) as u8,
    (AXIS_MAX >> 8) as u8,
    0x75,
    0x10,
    0x95,
    0x01,
    0x81,
    0x02,
    0x09,
    0x31,
    0x81,
    0x02, // Y
    0xC0,
];

const TOUCH_FOOTER: &[u8] = &[
    0x05, 0x0D, 0x09, 0x54, 0x15, 0x00, 0x25, 0x02, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, 0xC0,
];

const CONSUMER: &[u8] = &[
    0x05,
    0x0C,
    0x09,
    0x01,
    0xA1,
    0x01,
    0x85,
    CONSUMER_REPORT,
    0x15,
    0x00,
    0x26,
    0xFF,
    0x03,
    0x19,
    0x00,
    0x2A,
    0xFF,
    0x03,
    0x75,
    0x10,
    0x95,
    0x01,
    0x81,
    0x00,
    0xC0,
];

const KEYBOARD: &[u8] = &[
    0x05,
    0x01,
    0x09,
    0x06,
    0xA1,
    0x01,
    0x85,
    KEYBOARD_REPORT, // Keyboard / Application
    0x05,
    0x07,
    0x19,
    0xE0,
    0x29,
    0xE7,
    0x15,
    0x00,
    0x25,
    0x01, // modifiers
    0x75,
    0x01,
    0x95,
    0x08,
    0x81,
    0x02,
    0x75,
    0x08,
    0x95,
    0x01,
    0x81,
    0x01, // + reserved byte
    0x15,
    0x00,
    0x26,
    0xFF,
    0x00,
    0x19,
    0x00,
    0x2A,
    0xFF,
    0x00, // keys 0..255
    0x75,
    0x08,
    0x95,
    0x06,
    0x81,
    0x00,
    0xC0,
];

pub fn report_map() -> Vec<u8> {
    [
        MOUSE,
        TOUCH_HEADER,
        FINGER,
        FINGER,
        TOUCH_FOOTER,
        CONSUMER,
        KEYBOARD,
    ]
    .concat()
}

/// One finger. `x` and `y` are `0..=AXIS_MAX` in the phone's portrait frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact {
    pub id: u8,
    pub x: u16,
    pub y: u16,
    pub down: bool,
}

/// Encodes up to two fingers. A lifted finger must be sent at its last position, otherwise iOS
/// sees it jump to the corner first.
pub fn touch(contacts: &[Contact]) -> Vec<u8> {
    debug_assert!(contacts.len() <= 2);
    let mut report = vec![0; 13];
    for (slot, c) in report.as_chunks_mut::<6>().0.iter_mut().zip(contacts) {
        slot[0] = u8::from(c.down);
        slot[1] = c.id;
        slot[2..4].copy_from_slice(&c.x.min(AXIS_MAX).to_le_bytes());
        slot[4..6].copy_from_slice(&c.y.min(AXIS_MAX).to_le_bytes());
    }
    report[12] = contacts.len().min(2) as u8;
    report
}

/// A consumer key held down, or `0` for released.
pub fn consumer(usage: u16) -> Vec<u8> {
    usage.to_le_bytes().to_vec()
}

pub const LEFT_SHIFT: u8 = 0x02;

/// Modifier bits (bit 0 = left Control .. bit 7 = right Command) and one key, `0` for none.
pub fn keyboard(modifiers: u8, key: u8) -> Vec<u8> {
    vec![modifiers, 0, key, 0, 0, 0, 0, 0]
}

/// What a report looks like when nothing is pressed.
pub fn idle(report_id: u8) -> Vec<u8> {
    match report_id {
        MOUSE_REPORT => vec![0; 4],
        CONSUMER_REPORT => consumer(0),
        KEYBOARD_REPORT => keyboard(0, 0),
        _ => touch(&[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_map_has_the_size_iphones_were_tested_with() {
        // IceScreen Touch documents 263 bytes for mouse + touch + consumer + keyboard.
        assert_eq!(report_map().len(), 263);
    }

    #[test]
    fn collections_are_balanced() {
        let map = report_map();
        let (mut i, mut depth) = (0, 0);
        while i < map.len() {
            match map[i] & 0xFC {
                0xA0 => depth += 1,
                0xC0 => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0);
            i += 1 + [0, 1, 2, 4][(map[i] & 3) as usize];
        }
        assert_eq!((i, depth), (map.len(), 0));
    }

    #[test]
    fn touch_report_keeps_the_position_when_lifted() {
        let finger = Contact {
            id: 1,
            x: 0x1234,
            y: 20_000,
            down: false,
        };
        assert_eq!(
            touch(&[finger]),
            [0, 1, 0x34, 0x12, 0x10, 0x27, 0, 0, 0, 0, 0, 0, 1]
        );
        assert_eq!(touch(&[]), [0; 13]);
    }
}
