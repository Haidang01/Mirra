mod chrome;
pub(crate) mod glass;
mod icons;
mod theme;
mod widgets;

pub(crate) use chrome::is_transient_backend;
pub use chrome::{
    paint_dynamic_island_centered, paint_floating_tab_bar, paint_ios_battery,
    paint_iphone_hero_widget,
};
pub use icons::{paint_icon, paint_ios_settings_icon, IosIcon};
pub use theme::{apply_ios_visuals, IosPalette};
pub use widgets::{
    glass_card_full, ios_badge, ios_button, ios_circle_icon_button, ios_control_tile, ios_hairline,
    ios_segmented_control, ios_split_row, ios_switch, IosButtonStyle,
};
