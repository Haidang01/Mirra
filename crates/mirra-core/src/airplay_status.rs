//! What the phone window has to tell the user about the AirPlay connection.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AirPlayLink {
    /// No phone has mirrored yet.
    #[default]
    Waiting,
    Live,
    /// A phone mirrored, then stopped or left the network.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AirPlayStatus {
    pub link: AirPlayLink,
    /// The phone still mirrors, but its screen is off: the picture stands still.
    pub screen_off: bool,
    /// PIN to show while a new phone pairs.
    pub pin: Option<String>,
    /// Key of the phone that mirrors, or did last.
    pub phone: Option<String>,
}
