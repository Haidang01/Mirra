//! What each iPhone looks like from the front, so that its window can look the same.
//!
//! Sizes come from Apple's technical specifications, places of the buttons and antenna lines from
//! the drawings in Apple's iPhone User Guide. It has none of the iPhone 17 Pro, which is the size
//! of the 18 Pro, and of the iPhone Air: both borrow their places from the 18 Pro. The colors of the metal are matched by eye.

/// How the metal around the phone throws back light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetalFinish {
    /// Blasted aluminum.
    Satin,
    /// Shiny steel or titanium.
    Polished,
    /// Titanium with fine lines along the edge.
    Brushed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Earpiece {
    /// A slit between the metal and the glass.
    TopEdge,
    /// In the notch, which the mirrored picture covers.
    Notch,
    /// Above the screen, on a phone with a Home button below it.
    Forehead,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PhoneColor {
    pub key: &'static str,
    pub vi: &'static str,
    pub en: &'static str,
    /// Color of the frame, not of the back.
    pub metal: [u8; 3],
}

/// Start and end of something along an edge, measured from the top, where the phone is 1 long.
pub type Span = (f32, f32);

/// A place on the back, measured from its top left corner as seen from behind.
pub type Place = (f32, f32);

/// What the phone looks like from behind. Lengths are in millimeters.
#[derive(Debug, PartialEq)]
pub struct PhoneBack {
    pub thickness: f32,
    /// One for each of the phone's colors.
    pub glass: &'static [[u8; 3]],
    /// Middle and size of the raised part around the cameras.
    pub plateau: (Place, (f32, f32)),
    pub plateau_radius: f32,
    pub plateau_height: f32,
    pub lenses: [Place; 3],
    pub lens_radius: f32,
    /// Counted from the back, not from the raised part.
    pub lens_height: f32,
    pub flash: Place,
    pub lidar: Place,
    pub microphone: Place,
}

/// Lengths are in millimeters.
#[derive(Debug, PartialEq)]
pub struct PhoneModel {
    /// What the phone calls itself, for example `iPhone15,3`.
    pub ids: &'static [&'static str],
    pub name: &'static str,
    pub body: (f32, f32),
    pub screen: (f32, f32),
    pub screen_radius: f32,
    pub finish: MetalFinish,
    /// The first is the one to show until the user picks another.
    pub colors: &'static [PhoneColor],
    /// Switch or Action button, volume up, volume down.
    pub left: [Span; 3],
    pub side_button: Span,
    pub camera_control: Option<Span>,
    /// Middle of the lines across the metal on both sides.
    pub antennas: (f32, f32),
    /// A switch has a line in its middle, an Action button has none.
    pub has_mute_switch: bool,
    pub earpiece: Earpiece,
    /// Known for phones that can be turned around in their window.
    pub back: Option<&'static PhoneBack>,
}

impl PhoneModel {
    /// The phone with this id, or one that looks like most iPhones.
    pub fn find(id: Option<&str>) -> &'static Self {
        id.and_then(Self::known).unwrap_or(&UNKNOWN)
    }

    pub fn known(id: &str) -> Option<&'static Self> {
        PHONES.iter().find(|phone| phone.ids.contains(&id))
    }

    /// Color of the back that belongs to a color of the frame.
    pub fn back_color(&self, color: &PhoneColor) -> Option<[u8; 3]> {
        let at = self.colors.iter().position(|c| c == color)?;
        self.back?.glass.get(at).copied()
    }

    /// The color the user picked, if this phone was sold in it.
    pub fn color(&self, key: Option<&str>) -> &'static PhoneColor {
        self.colors
            .iter()
            .find(|color| Some(color.key) == key)
            .unwrap_or(&self.colors[0])
    }
}

const fn color(key: &'static str, vi: &'static str, en: &'static str, metal: u32) -> PhoneColor {
    let [_, r, g, b] = metal.to_be_bytes();
    PhoneColor {
        key,
        vi,
        en,
        metal: [r, g, b],
    }
}

const SE_2: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const SE_3: &[PhoneColor] = &[
    color("midnight", "Xanh đêm", "Midnight", 0x2B333E),
    color("starlight", "Ánh sao", "Starlight", 0xDDD6CB),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const IPHONE_11: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("green", "Xanh lá", "Green", 0xA8D3C0),
    color("yellow", "Vàng", "Yellow", 0xE8D27C),
    color("purple", "Tím", "Purple", 0xC6BED2),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const IPHONE_11_PRO: &[PhoneColor] = &[
    color("space_gray", "Xám không gian", "Space Gray", 0x55565A),
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("gold", "Vàng", "Gold", 0xE0C49B),
    color("midnight_green", "Xanh rêu", "Midnight Green", 0x565E55),
];
const IPHONE_12: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("blue", "Xanh dương", "Blue", 0x1F4568),
    color("green", "Xanh lá", "Green", 0xC0DDBF),
    color("purple", "Tím", "Purple", 0xB5AED6),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const IPHONE_12_PRO: &[PhoneColor] = &[
    color("graphite", "Xám than chì", "Graphite", 0x5C5B57),
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("gold", "Vàng", "Gold", 0xE0C49B),
    color(
        "pacific_blue",
        "Xanh Thái Bình Dương",
        "Pacific Blue",
        0x40565F,
    ),
];
const IPHONE_13: &[PhoneColor] = &[
    color("midnight", "Xanh đêm", "Midnight", 0x2B333E),
    color("starlight", "Ánh sao", "Starlight", 0xDDD6CB),
    color("blue", "Xanh dương", "Blue", 0x366A8D),
    color("pink", "Hồng", "Pink", 0xE5C6C0),
    color("green", "Xanh lá", "Green", 0x48573F),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const IPHONE_13_PRO: &[PhoneColor] = &[
    color("graphite", "Xám than chì", "Graphite", 0x5C5B57),
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("gold", "Vàng", "Gold", 0xE0C49B),
    color("sierra_blue", "Xanh Sierra", "Sierra Blue", 0x9DB4C8),
    color("alpine_green", "Xanh Alpine", "Alpine Green", 0x59664F),
];
const IPHONE_14: &[PhoneColor] = &[
    color("midnight", "Xanh đêm", "Midnight", 0x2B333E),
    color("starlight", "Ánh sao", "Starlight", 0xDDD6CB),
    color("blue", "Xanh dương", "Blue", 0x93A9BF),
    color("purple", "Tím", "Purple", 0xC9C1D0),
    color("yellow", "Vàng", "Yellow", 0xE8D67A),
    color("red", "Đỏ", "Red", 0xB3252F),
];
const IPHONE_14_PRO: &[PhoneColor] = &[
    color("space_black", "Đen không gian", "Space Black", 0x4B4845),
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("gold", "Vàng", "Gold", 0xE0C49B),
    color("deep_purple", "Tím đậm", "Deep Purple", 0x655A6C),
];
// The cameras are measured from the drawing in the iPhone User Guide, the heights are estimated.
const IPHONE_14_PRO_MAX_BACK: PhoneBack = PhoneBack {
    thickness: 7.85,
    glass: &[
        [0x3A, 0x39, 0x38],
        [0xE9, 0xEA, 0xE8],
        [0xF1, 0xE3, 0xC9],
        [0x52, 0x49, 0x5C],
    ],
    plateau: ((22.2, 22.8), (37.3, 38.7)),
    plateau_radius: 9.6,
    plateau_height: 1.7,
    lenses: [(13.4, 13.4), (13.4, 31.9), (30.9, 22.7)],
    lens_radius: 8.1,
    lens_height: 4.1,
    flash: (30.9, 9.9),
    lidar: (30.9, 35.4),
    microphone: (36.6, 32.7),
};
const IPHONE_15: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("blue", "Xanh dương", "Blue", 0xBFCAD2),
    color("green", "Xanh lá", "Green", 0xC3CFBB),
    color("yellow", "Vàng", "Yellow", 0xDED3AE),
    color("pink", "Hồng", "Pink", 0xDFC6C6),
];
const IPHONE_15_PRO: &[PhoneColor] = &[
    color("black", "Titan đen", "Black Titanium", 0x4A4A4C),
    color("white", "Titan trắng", "White Titanium", 0xD5D2CC),
    color("blue", "Titan xanh", "Blue Titanium", 0x4B5160),
    color("natural", "Titan tự nhiên", "Natural Titanium", 0xA9A39A),
];
const IPHONE_16: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("pink", "Hồng", "Pink", 0xE09CC4),
    color("teal", "Xanh mòng két", "Teal", 0x9ABDBB),
    color("ultramarine", "Xanh ultramarine", "Ultramarine", 0x8295DB),
];
const IPHONE_16_PRO: &[PhoneColor] = &[
    color("black", "Titan đen", "Black Titanium", 0x4A4A4C),
    color("white", "Titan trắng", "White Titanium", 0xD5D2CC),
    color("natural", "Titan tự nhiên", "Natural Titanium", 0xA9A39A),
    color("desert", "Titan sa mạc", "Desert Titanium", 0xC4A68C),
];
const IPHONE_16E: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
];
const IPHONE_17E: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("pink", "Hồng", "Pink", 0xE6CBCB),
];
const IPHONE_17: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("white", "Trắng", "White", 0xD9DADC),
    color("mist_blue", "Xanh sương", "Mist Blue", 0x96AAC4),
    color("sage", "Xanh xô thơm", "Sage", 0xA7B38F),
    color("lavender", "Tím oải hương", "Lavender", 0xCFC2DC),
];
const AIR: &[PhoneColor] = &[
    color("space_black", "Đen không gian", "Space Black", 0x3E3F43),
    color("cloud_white", "Trắng mây", "Cloud White", 0xDCDCDD),
    color("light_gold", "Vàng nhạt", "Light Gold", 0xE0D2B4),
    color("sky_blue", "Xanh da trời", "Sky Blue", 0xC5D5E0),
];
const IPHONE_17_PRO: &[PhoneColor] = &[
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("cosmic_orange", "Cam vũ trụ", "Cosmic Orange", 0xD9793C),
    color("deep_blue", "Xanh đậm", "Deep Blue", 0x3A435A),
];
const IPHONE_18_PRO: &[PhoneColor] = &[
    color("black", "Đen", "Black", 0x3B3C40),
    color("silver", "Bạc", "Silver", 0xD6D7DA),
    color("glacier", "Xanh băng", "Glacier", 0xB4C6D0),
    color("burgundy", "Đỏ rượu", "Burgundy", 0x5E2A35),
];
/// Stands in for a phone that did not tell what it is, or is newer than this list.
static UNKNOWN: PhoneModel = PhoneModel {
    ids: &[],
    name: "iPhone",
    body: (70.6, 146.6),
    screen: (65.1, 141.1),
    screen_radius: 9.1,
    finish: MetalFinish::Brushed,
    colors: IPHONE_15_PRO,
    left: [(0.193, 0.236), (0.269, 0.347), (0.368, 0.446)],
    side_button: (0.335, 0.448),
    camera_control: None,
    antennas: (0.086, 0.907),
    has_mute_switch: false,
    earpiece: Earpiece::TopEdge,
    back: None,
};
// Some places happen to be close to 1/pi.
#[allow(clippy::approx_constant)]
static PHONES: &[PhoneModel] = &[
    PhoneModel {
        ids: &["iPhone12,8"],
        name: "iPhone SE (2nd generation)",
        body: (67.3, 138.4),
        screen: (58.4, 103.9),
        screen_radius: 0.0,
        finish: MetalFinish::Satin,
        colors: SE_2,
        left: [(0.129, 0.169), (0.215, 0.287), (0.305, 0.378)],
        side_button: (0.215, 0.288),
        camera_control: None,
        antennas: (0.060, 0.940),
        has_mute_switch: true,
        earpiece: Earpiece::Forehead,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,6"],
        name: "iPhone SE (3rd generation)",
        body: (67.3, 138.4),
        screen: (58.4, 103.9),
        screen_radius: 0.0,
        finish: MetalFinish::Satin,
        colors: SE_3,
        left: [(0.129, 0.169), (0.215, 0.287), (0.305, 0.378)],
        side_button: (0.215, 0.288),
        camera_control: None,
        antennas: (0.060, 0.940),
        has_mute_switch: true,
        earpiece: Earpiece::Forehead,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone12,1"],
        name: "iPhone 11",
        body: (75.7, 150.9),
        screen: (64.5, 139.6),
        screen_radius: 6.5,
        finish: MetalFinish::Satin,
        colors: IPHONE_11,
        left: [(0.140, 0.179), (0.207, 0.278), (0.291, 0.360)],
        side_button: (0.229, 0.340),
        camera_control: None,
        antennas: (0.105, 0.893),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone12,3"],
        name: "iPhone 11 Pro",
        body: (71.4, 144.0),
        screen: (62.4, 135.1),
        screen_radius: 6.5,
        finish: MetalFinish::Polished,
        colors: IPHONE_11_PRO,
        left: [(0.158, 0.194), (0.226, 0.298), (0.316, 0.388)],
        side_button: (0.252, 0.370),
        camera_control: None,
        antennas: (0.105, 0.893),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone12,5"],
        name: "iPhone 11 Pro Max",
        body: (77.8, 158.0),
        screen: (68.9, 149.1),
        screen_radius: 6.5,
        finish: MetalFinish::Polished,
        colors: IPHONE_11_PRO,
        left: [(0.147, 0.180), (0.211, 0.277), (0.294, 0.361)],
        side_button: (0.229, 0.335),
        camera_control: None,
        antennas: (0.100, 0.898),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone13,1"],
        name: "iPhone 12 mini",
        body: (64.2, 131.5),
        screen: (57.6, 124.9),
        screen_radius: 6.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_12,
        left: [(0.143, 0.188), (0.227, 0.317), (0.342, 0.432)],
        side_button: (0.247, 0.386),
        camera_control: None,
        antennas: (0.111, 0.887),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone13,2"],
        name: "iPhone 12",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_12,
        left: [(0.161, 0.200), (0.234, 0.308), (0.326, 0.402)],
        side_button: (0.257, 0.375),
        camera_control: None,
        antennas: (0.108, 0.891),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone13,3"],
        name: "iPhone 12 Pro",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Polished,
        colors: IPHONE_12_PRO,
        left: [(0.161, 0.200), (0.232, 0.309), (0.326, 0.401)],
        side_button: (0.257, 0.376),
        camera_control: None,
        antennas: (0.108, 0.891),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone13,4"],
        name: "iPhone 12 Pro Max",
        body: (78.1, 160.8),
        screen: (71.2, 154.1),
        screen_radius: 8.9,
        finish: MetalFinish::Polished,
        colors: IPHONE_12_PRO,
        left: [(0.181, 0.219), (0.253, 0.324), (0.344, 0.416)],
        side_button: (0.283, 0.397),
        camera_control: None,
        antennas: (0.100, 0.898),
        has_mute_switch: true,
        earpiece: Earpiece::Notch,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,4"],
        name: "iPhone 13 mini",
        body: (64.2, 131.5),
        screen: (57.6, 124.9),
        screen_radius: 6.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_13,
        left: [(0.141, 0.189), (0.225, 0.312), (0.335, 0.423)],
        side_button: (0.253, 0.396),
        camera_control: None,
        antennas: (0.088, 0.911),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,5"],
        name: "iPhone 13",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_13,
        left: [(0.188, 0.230), (0.264, 0.344), (0.363, 0.441)],
        side_button: (0.285, 0.411),
        camera_control: None,
        antennas: (0.102, 0.897),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,2"],
        name: "iPhone 13 Pro",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Polished,
        colors: IPHONE_13_PRO,
        left: [(0.195, 0.236), (0.268, 0.342), (0.360, 0.434)],
        side_button: (0.300, 0.420),
        camera_control: None,
        antennas: (0.105, 0.894),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,3"],
        name: "iPhone 13 Pro Max",
        body: (78.1, 160.8),
        screen: (71.2, 154.1),
        screen_radius: 8.9,
        finish: MetalFinish::Polished,
        colors: IPHONE_13_PRO,
        left: [(0.176, 0.216), (0.245, 0.318), (0.335, 0.407)],
        side_button: (0.267, 0.377),
        camera_control: None,
        antennas: (0.098, 0.897),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,7"],
        name: "iPhone 14",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_14,
        left: [(0.188, 0.231), (0.265, 0.343), (0.362, 0.442)],
        side_button: (0.284, 0.410),
        camera_control: None,
        antennas: (0.102, 0.897),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone14,8"],
        name: "iPhone 14 Plus",
        body: (78.1, 160.8),
        screen: (71.2, 154.1),
        screen_radius: 8.9,
        finish: MetalFinish::Satin,
        colors: IPHONE_14,
        left: [(0.178, 0.217), (0.246, 0.319), (0.337, 0.408)],
        side_button: (0.263, 0.376),
        camera_control: None,
        antennas: (0.098, 0.897),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone15,2"],
        name: "iPhone 14 Pro",
        body: (71.5, 147.5),
        screen: (65.1, 141.1),
        screen_radius: 9.1,
        finish: MetalFinish::Polished,
        colors: IPHONE_14_PRO,
        left: [(0.195, 0.236), (0.268, 0.342), (0.360, 0.434)],
        side_button: (0.300, 0.420),
        camera_control: None,
        antennas: (0.105, 0.894),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone15,3"],
        name: "iPhone 14 Pro Max",
        body: (77.6, 160.7),
        screen: (71.2, 154.4),
        screen_radius: 9.1,
        finish: MetalFinish::Polished,
        colors: IPHONE_14_PRO,
        left: [(0.175, 0.216), (0.245, 0.318), (0.336, 0.407)],
        side_button: (0.287, 0.396),
        camera_control: None,
        antennas: (0.098, 0.897),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: Some(&IPHONE_14_PRO_MAX_BACK),
    },
    PhoneModel {
        ids: &["iPhone15,4"],
        name: "iPhone 15",
        body: (71.6, 147.6),
        screen: (65.1, 141.1),
        screen_radius: 9.1,
        finish: MetalFinish::Satin,
        colors: IPHONE_15,
        left: [(0.189, 0.232), (0.265, 0.344), (0.363, 0.442)],
        side_button: (0.284, 0.411),
        camera_control: None,
        antennas: (0.087, 0.908),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone15,5"],
        name: "iPhone 15 Plus",
        body: (77.8, 160.9),
        screen: (71.2, 154.4),
        screen_radius: 9.1,
        finish: MetalFinish::Satin,
        colors: IPHONE_15,
        left: [(0.190, 0.232), (0.266, 0.344), (0.363, 0.443)],
        side_button: (0.284, 0.411),
        camera_control: None,
        antennas: (0.087, 0.908),
        has_mute_switch: true,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone16,1"],
        name: "iPhone 15 Pro",
        body: (70.6, 146.6),
        screen: (65.1, 141.1),
        screen_radius: 9.1,
        finish: MetalFinish::Brushed,
        colors: IPHONE_15_PRO,
        left: [(0.193, 0.236), (0.269, 0.347), (0.368, 0.446)],
        side_button: (0.335, 0.448),
        camera_control: None,
        antennas: (0.086, 0.907),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone16,2"],
        name: "iPhone 15 Pro Max",
        body: (76.7, 159.9),
        screen: (71.2, 154.4),
        screen_radius: 9.1,
        finish: MetalFinish::Brushed,
        colors: IPHONE_15_PRO,
        left: [(0.177, 0.217), (0.246, 0.319), (0.337, 0.410)],
        side_button: (0.300, 0.408),
        camera_control: None,
        antennas: (0.097, 0.900),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone17,3"],
        name: "iPhone 16",
        body: (71.6, 147.6),
        screen: (65.1, 141.1),
        screen_radius: 9.1,
        finish: MetalFinish::Satin,
        colors: IPHONE_16,
        left: [(0.206, 0.248), (0.282, 0.360), (0.381, 0.459)],
        side_button: (0.317, 0.443),
        camera_control: Some((0.597, 0.713)),
        antennas: (0.087, 0.908),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone17,4"],
        name: "iPhone 16 Plus",
        body: (77.8, 160.9),
        screen: (71.2, 154.4),
        screen_radius: 9.1,
        finish: MetalFinish::Satin,
        colors: IPHONE_16,
        left: [(0.200, 0.238), (0.273, 0.340), (0.362, 0.428)],
        side_button: (0.309, 0.411),
        camera_control: Some((0.636, 0.745)),
        antennas: (0.087, 0.909),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone17,1"],
        name: "iPhone 16 Pro",
        body: (71.5, 149.6),
        screen: (66.6, 144.8),
        screen_radius: 10.3,
        finish: MetalFinish::Brushed,
        colors: IPHONE_16_PRO,
        left: [(0.208, 0.253), (0.285, 0.365), (0.384, 0.460)],
        side_button: (0.313, 0.425),
        camera_control: Some((0.597, 0.713)),
        antennas: (0.086, 0.907),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone17,2"],
        name: "iPhone 16 Pro Max",
        body: (77.6, 163.0),
        screen: (72.9, 158.4),
        screen_radius: 10.3,
        finish: MetalFinish::Brushed,
        colors: IPHONE_16_PRO,
        left: [(0.186, 0.224), (0.255, 0.327), (0.345, 0.412)],
        side_button: (0.288, 0.397),
        camera_control: Some((0.636, 0.745)),
        antennas: (0.096, 0.900),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone17,5"],
        name: "iPhone 16e",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_16E,
        left: [(0.190, 0.236), (0.268, 0.342), (0.360, 0.434)],
        side_button: (0.300, 0.420),
        camera_control: None,
        antennas: (0.105, 0.894),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone18,5"],
        name: "iPhone 17e",
        body: (71.5, 146.7),
        screen: (64.6, 139.8),
        screen_radius: 7.8,
        finish: MetalFinish::Satin,
        colors: IPHONE_17E,
        left: [(0.190, 0.236), (0.268, 0.342), (0.360, 0.434)],
        side_button: (0.300, 0.420),
        camera_control: None,
        antennas: (0.105, 0.894),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone18,3"],
        name: "iPhone 17",
        body: (71.5, 149.6),
        screen: (66.6, 144.8),
        screen_radius: 10.3,
        finish: MetalFinish::Satin,
        colors: IPHONE_17,
        left: [(0.206, 0.253), (0.287, 0.362), (0.381, 0.456)],
        side_button: (0.311, 0.430),
        camera_control: Some((0.593, 0.712)),
        antennas: (0.108, 0.890),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone18,4"],
        name: "iPhone Air",
        body: (74.7, 156.2),
        screen: (69.6, 151.1),
        screen_radius: 10.3,
        finish: MetalFinish::Polished,
        colors: AIR,
        left: [(0.198, 0.245), (0.273, 0.348), (0.364, 0.438)],
        side_button: (0.301, 0.414),
        camera_control: Some((0.616, 0.729)),
        antennas: (0.103, 0.897),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone18,1"],
        name: "iPhone 17 Pro",
        body: (71.9, 150.0),
        screen: (66.6, 144.8),
        screen_radius: 10.3,
        finish: MetalFinish::Satin,
        colors: IPHONE_17_PRO,
        left: [(0.205, 0.253), (0.286, 0.362), (0.380, 0.456)],
        side_button: (0.317, 0.433),
        camera_control: Some((0.597, 0.713)),
        antennas: (0.105, 0.893),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone18,2"],
        name: "iPhone 17 Pro Max",
        body: (78.0, 163.4),
        screen: (72.9, 158.4),
        screen_radius: 10.3,
        finish: MetalFinish::Satin,
        colors: IPHONE_17_PRO,
        left: [(0.191, 0.235), (0.261, 0.333), (0.349, 0.419)],
        side_button: (0.285, 0.394),
        camera_control: Some((0.636, 0.745)),
        antennas: (0.100, 0.902),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone19,2"],
        name: "iPhone 18 Pro",
        body: (71.9, 150.0),
        screen: (66.6, 144.8),
        screen_radius: 10.3,
        finish: MetalFinish::Satin,
        colors: IPHONE_18_PRO,
        left: [(0.205, 0.253), (0.286, 0.362), (0.380, 0.456)],
        side_button: (0.317, 0.433),
        camera_control: Some((0.597, 0.713)),
        antennas: (0.105, 0.893),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
    PhoneModel {
        ids: &["iPhone19,3", "iPhone19,7"],
        name: "iPhone 18 Pro Max",
        body: (78.0, 163.4),
        screen: (72.9, 158.4),
        screen_radius: 10.3,
        finish: MetalFinish::Satin,
        colors: IPHONE_18_PRO,
        left: [(0.191, 0.235), (0.261, 0.333), (0.349, 0.419)],
        side_button: (0.285, 0.394),
        camera_control: Some((0.636, 0.745)),
        antennas: (0.100, 0.902),
        has_mute_switch: false,
        earpiece: Earpiece::TopEdge,
        back: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_phone_and_its_color() {
        let phone = PhoneModel::find(Some("iPhone15,3"));
        assert_eq!(phone.name, "iPhone 14 Pro Max");
        assert_eq!(phone.color(Some("gold")).en, "Gold");
        // Never sold in that color.
        assert_eq!(phone.color(Some("cosmic_orange")).key, "space_black");
        assert_eq!(phone.color(None).key, "space_black");
        assert!(phone.back_color(phone.color(None)).is_some());
        assert_eq!(PhoneModel::find(None).back_color(&IPHONE_15_PRO[0]), None);
        assert_eq!(PhoneModel::find(Some("iPhone99,1")).name, "iPhone");
        assert_eq!(PhoneModel::find(None).name, "iPhone");
    }

    #[test]
    fn every_phone_can_be_drawn() {
        for phone in PHONES.iter().chain([&UNKNOWN]) {
            let name = phone.name;
            assert!(phone.body.0 > phone.screen.0 + 4.0, "{name}");
            assert!(phone.body.1 > phone.screen.1 + 4.0, "{name}");
            let [mute, up, down] = phone.left;
            let mut right = vec![phone.side_button];
            right.extend(phone.camera_control);
            for side in [vec![mute, up, down], right] {
                assert!(side.iter().all(|s| s.0 < s.1), "{name}");
                assert!(side.windows(2).all(|s| s[0].1 < s[1].0), "{name}");
            }
            if let Some(back) = phone.back {
                assert_eq!(back.glass.len(), phone.colors.len(), "{name}");
            }
            for (i, color) in phone.colors.iter().enumerate() {
                let same = |c: &PhoneColor| c.key == color.key;
                assert_eq!(phone.colors.iter().position(same), Some(i), "{name}");
            }
        }
        let ids: Vec<_> = PHONES.iter().flat_map(|p| p.ids).collect();
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), unique.len());
    }
}
