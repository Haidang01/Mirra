//! Apple Notification Center Service: what the iPhone sends about its notifications.
//!
//! The iPhone announces each notification with a number. The PC then asks for its app and text,
//! and once per app for the name of the app. Answers can arrive in several pieces. This file has
//! no Bluetooth calls; `notifications.rs` carries the bytes.
//!
//! Reference: Apple Notification Center Service (ANCS) Specification.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

const GET_NOTIFICATION: u8 = 0;
const GET_APP: u8 = 1;

const EVENT_ADDED: u8 = 0;
const EVENT_MODIFIED: u8 = 1;
const EVENT_REMOVED: u8 = 2;
const FLAG_SILENT: u8 = 1 << 0;
/// It was already on the phone before the PC connected.
const FLAG_PRE_EXISTING: u8 = 1 << 2;

const CATEGORY_INCOMING_CALL: u8 = 1;

const APP_ID: u8 = 0;
const TITLE: u8 = 1;
const SUBTITLE: u8 = 2;
const MESSAGE: u8 = 3;
const APP_NAME: u8 = 0;
/// Longest texts to ask for, in bytes. Windows shows about four lines.
const MAX_TITLE: u16 = 128;
const MAX_MESSAGE: u16 = 512;

/// More than this waiting at once is a flood; the oldest are dropped.
const MAX_WAITING: usize = 32;
const MAX_ANSWER: usize = 4096;

/// One notification of the iPhone. Has no `Debug`, so that its text cannot end up in the log.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct PhoneNotification {
    /// Valid until the iPhone disconnects.
    pub id: u32,
    /// Bundle identifier of the app, such as `com.apple.MobileSMS`.
    pub app_id: String,
    /// Name of the app as the iPhone shows it. Empty if the iPhone did not tell.
    pub app: String,
    pub title: String,
    pub subtitle: String,
    pub message: String,
    pub is_silent: bool,
    /// A call that waits to be answered.
    pub is_ringing: bool,
}

/// What the announcement already tells about a notification.
#[derive(Clone, Copy, Default)]
struct Traits {
    is_silent: bool,
    is_ringing: bool,
}

/// What to do after something arrived from the iPhone.
#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub(super) enum Step {
    /// Write to the control point.
    Ask(Vec<u8>),
    Show(PhoneNotification),
    Remove(u32),
}

enum Asked {
    Notification {
        id: u32,
        traits: Traits,
    },
    App {
        id: String,
        about: PhoneNotification,
    },
}

/// The conversation with one connected iPhone. Asks one question at a time.
#[derive(Default)]
pub(super) struct Conversation {
    waiting: VecDeque<(u32, Traits)>,
    asked: Option<Asked>,
    /// The notification being asked about was removed on the phone in the meantime.
    is_gone: bool,
    answer: Vec<u8>,
    app_names: HashMap<String, String>,
    /// Hash of the text last shown for each notification. iOS reports changes that change nothing.
    shown: HashMap<u32, u64>,
}

impl Conversation {
    /// `true` while an answer is expected.
    pub fn is_waiting(&self) -> bool {
        self.asked.is_some()
    }

    /// Handles a Notification Source packet. Without `is_wanted` no text is ever asked for.
    pub fn announced(&mut self, packet: &[u8], is_wanted: bool) -> Vec<Step> {
        let &[event, flags, category, _count, a, b, c, d, ..] = packet else {
            return Vec::new();
        };
        let id = u32::from_le_bytes([a, b, c, d]);
        match event {
            EVENT_REMOVED => {
                self.waiting.retain(|(waiting, _)| *waiting != id);
                self.is_gone |= match &self.asked {
                    Some(Asked::Notification { id: asked, .. }) => *asked == id,
                    Some(Asked::App { about, .. }) => about.id == id,
                    None => false,
                };
                if self.shown.remove(&id).is_some() {
                    return vec![Step::Remove(id)];
                }
                Vec::new()
            }
            EVENT_ADDED | EVENT_MODIFIED if is_wanted && flags & FLAG_PRE_EXISTING == 0 => {
                self.waiting.retain(|(waiting, _)| *waiting != id);
                if self.waiting.len() == MAX_WAITING {
                    self.waiting.pop_front();
                }
                let traits = Traits {
                    is_silent: flags & FLAG_SILENT != 0,
                    is_ringing: category == CATEGORY_INCOMING_CALL,
                };
                self.waiting.push_back((id, traits));
                self.ask_next()
            }
            _ => Vec::new(),
        }
    }

    /// Handles a Data Source packet, which can be just a piece of an answer.
    pub fn answered(&mut self, packet: &[u8]) -> Vec<Step> {
        self.answer.extend_from_slice(packet);
        if !self.is_expected_answer() {
            // The rest of a late answer. The expected one starts with a new packet.
            self.answer = packet.to_vec();
            if !self.is_expected_answer() {
                self.answer.clear();
                return Vec::new();
            }
        }
        let mut steps = Vec::new();
        match &self.asked {
            Some(Asked::Notification { id, traits }) => {
                let Some(found) = parse_notification(&self.answer, *id, *traits) else {
                    return self.give_up_if_too_long();
                };
                let mut notification = found;
                let app_id = notification.app_id.clone();
                self.asked = None;
                if let Some(name) = self.app_names.get(&app_id) {
                    notification.app.clone_from(name);
                    self.show(notification, &mut steps);
                } else if app_id.is_empty() {
                    self.show(notification, &mut steps);
                } else {
                    steps.push(Step::Ask(ask_app(&app_id)));
                    self.answer.clear();
                    self.asked = Some(Asked::App {
                        id: app_id,
                        about: notification,
                    });
                    return steps;
                }
            }
            Some(Asked::App { id, .. }) => {
                let Some(name) = parse_app(&self.answer, id) else {
                    return self.give_up_if_too_long();
                };
                if let Some(Asked::App { id, mut about }) = self.asked.take() {
                    about.app.clone_from(&name);
                    self.app_names.insert(id, name);
                    self.show(about, &mut steps);
                }
            }
            None => {}
        }
        steps.extend(self.ask_next());
        steps
    }

    /// The question was refused, or no answer came in time.
    pub fn unanswered(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        // The text is known by then, only the name of the app is missing.
        if let Some(Asked::App { about, .. }) = self.asked.take() {
            self.show(about, &mut steps);
        }
        steps.extend(self.ask_next());
        steps
    }

    /// Whether what arrived so far can be the answer to the open question.
    fn is_expected_answer(&self) -> bool {
        let start = match &self.asked {
            Some(Asked::Notification { id, .. }) => {
                [&[GET_NOTIFICATION][..], &id.to_le_bytes()].concat()
            }
            Some(Asked::App { id, .. }) => [&[GET_APP][..], id.as_bytes(), &[0]].concat(),
            None => return false,
        };
        self.answer.iter().zip(&start).all(|(a, b)| a == b)
    }

    fn give_up_if_too_long(&mut self) -> Vec<Step> {
        if self.answer.len() > MAX_ANSWER {
            return self.unanswered();
        }
        Vec::new()
    }

    fn show(&mut self, notification: PhoneNotification, steps: &mut Vec<Step>) {
        if self.is_gone {
            return;
        }
        let mut hasher = DefaultHasher::new();
        (
            &notification.title,
            &notification.subtitle,
            &notification.message,
        )
            .hash(&mut hasher);
        let hash = hasher.finish();
        if self.shown.insert(notification.id, hash) != Some(hash) {
            steps.push(Step::Show(notification));
        }
    }

    fn ask_next(&mut self) -> Vec<Step> {
        if self.asked.is_some() {
            return Vec::new();
        }
        self.answer.clear();
        self.is_gone = false;
        let Some((id, traits)) = self.waiting.pop_front() else {
            return Vec::new();
        };
        self.asked = Some(Asked::Notification { id, traits });
        vec![Step::Ask(ask_notification(id))]
    }
}

fn ask_notification(id: u32) -> Vec<u8> {
    let mut question = vec![GET_NOTIFICATION];
    question.extend(id.to_le_bytes());
    question.push(APP_ID);
    for (attribute, longest) in [
        (TITLE, MAX_TITLE),
        (SUBTITLE, MAX_TITLE),
        (MESSAGE, MAX_MESSAGE),
    ] {
        question.push(attribute);
        question.extend(longest.to_le_bytes());
    }
    question
}

fn ask_app(id: &str) -> Vec<u8> {
    let mut question = vec![GET_APP];
    question.extend(id.as_bytes());
    question.extend([0, APP_NAME]);
    question
}

/// Takes one `id, length, text` attribute off the front of `rest`.
fn take_attribute(rest: &mut &[u8]) -> Option<(u8, String)> {
    let (&[attribute, low, high], tail) = rest.split_first_chunk::<3>()?;
    let (text, tail) = tail.split_at_checked(u16::from_le_bytes([low, high]).into())?;
    *rest = tail;
    // A text cut to the longest length can end inside a letter.
    let text = String::from_utf8_lossy(text);
    Some((attribute, text.trim_end_matches('\u{FFFD}').to_string()))
}

/// The notification without the name of its app, once all of the answer is there.
fn parse_notification(answer: &[u8], id: u32, traits: Traits) -> Option<PhoneNotification> {
    let mut rest = answer.strip_prefix(&[GET_NOTIFICATION])?;
    rest = rest.strip_prefix(&id.to_le_bytes())?;
    let mut texts: [String; 4] = Default::default();
    for _ in 0..texts.len() {
        let (attribute, text) = take_attribute(&mut rest)?;
        if let Some(slot) = texts.get_mut(usize::from(attribute)) {
            *slot = text;
        }
    }
    let [app_id, title, subtitle, message] = texts;
    Some(PhoneNotification {
        id,
        app_id,
        app: String::new(),
        title,
        subtitle,
        message,
        is_silent: traits.is_silent,
        is_ringing: traits.is_ringing,
    })
}

fn parse_app(answer: &[u8], id: &str) -> Option<String> {
    let rest = answer.strip_prefix(&[GET_APP])?;
    let mut rest = rest.strip_prefix(id.as_bytes())?.strip_prefix(&[0])?;
    take_attribute(&mut rest).map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announce(event: u8, flags: u8, id: u32) -> Vec<u8> {
        let mut packet = vec![event, flags, 4, 1];
        packet.extend(id.to_le_bytes());
        packet
    }

    fn attribute(id: u8, text: &str) -> Vec<u8> {
        let mut bytes = vec![id];
        bytes.extend((text.len() as u16).to_le_bytes());
        bytes.extend(text.as_bytes());
        bytes
    }

    fn answer(id: u32, texts: [&str; 4]) -> Vec<u8> {
        let mut bytes = vec![GET_NOTIFICATION];
        bytes.extend(id.to_le_bytes());
        for (i, text) in texts.iter().enumerate() {
            bytes.extend(attribute(i as u8, text));
        }
        bytes
    }

    fn app_answer(id: &str, name: &str) -> Vec<u8> {
        let mut bytes = vec![GET_APP];
        bytes.extend(id.as_bytes());
        bytes.push(0);
        bytes.extend(attribute(APP_NAME, name));
        bytes
    }

    #[test]
    fn tells_a_ringing_call_from_a_missed_one() {
        for (category, is_ringing) in [(CATEGORY_INCOMING_CALL, true), (2, false)] {
            let mut talk = Conversation::default();
            let mut packet = announce(EVENT_ADDED, 0, 3);
            packet[2] = category;
            talk.announced(&packet, true);
            let steps = talk.answered(&answer(3, ["", "Mẹ", "", "Cuộc gọi đến"]));
            let [Step::Show(call)] = &steps[..] else {
                panic!("{steps:?}");
            };
            assert_eq!(call.is_ringing, is_ringing);
        }
    }

    fn zalo(id: u32, message: &str) -> PhoneNotification {
        PhoneNotification {
            id,
            app_id: "vn.zalo".into(),
            app: "Zalo".into(),
            title: "Mẹ".into(),
            subtitle: String::new(),
            message: message.into(),
            is_silent: false,
            is_ringing: false,
        }
    }

    /// A conversation that already knows the app and has shown notification 1.
    fn after_first() -> Conversation {
        let mut talk = Conversation::default();
        talk.announced(&announce(EVENT_ADDED, 0, 1), true);
        talk.answered(&answer(1, ["vn.zalo", "Mẹ", "", "Ăn cơm chưa?"]));
        let steps = talk.answered(&app_answer("vn.zalo", "Zalo"));
        assert_eq!(steps, [Step::Show(zalo(1, "Ăn cơm chưa?"))]);
        talk
    }

    #[test]
    fn asks_with_the_documented_bytes() {
        assert_eq!(
            ask_notification(0x0403_0201),
            [0, 1, 2, 3, 4, 0, 1, 128, 0, 2, 128, 0, 3, 0, 2]
        );
        assert_eq!(ask_app("a.b"), [1, b'a', b'.', b'b', 0, 0]);
    }

    #[test]
    fn puts_an_answer_together_from_small_pieces() {
        let mut talk = Conversation::default();
        assert_eq!(
            talk.announced(&announce(EVENT_ADDED, 0, 7), true),
            [Step::Ask(ask_notification(7))]
        );
        let mut steps = Vec::new();
        // Pieces end inside lengths and inside Vietnamese letters.
        for piece in answer(7, ["vn.zalo", "Mẹ", "", "Về chưa con?"]).chunks(3) {
            steps.extend(talk.answered(piece));
        }
        assert_eq!(steps, [Step::Ask(ask_app("vn.zalo"))]);
        let mut steps = Vec::new();
        for piece in app_answer("vn.zalo", "Zalo").chunks(4) {
            steps.extend(talk.answered(piece));
        }
        assert_eq!(steps, [Step::Show(zalo(7, "Về chưa con?"))]);
        assert!(!talk.is_waiting());
    }

    #[test]
    fn asks_for_an_app_name_only_once_and_one_thing_at_a_time() {
        let mut talk = after_first();
        assert_eq!(talk.announced(&announce(EVENT_ADDED, 0, 2), true).len(), 1);
        assert!(talk
            .announced(&announce(EVENT_ADDED, 0, 3), true)
            .is_empty());
        assert_eq!(
            talk.answered(&answer(2, ["vn.zalo", "Mẹ", "", "Hai"])),
            [Step::Show(zalo(2, "Hai")), Step::Ask(ask_notification(3))]
        );
    }

    #[test]
    fn old_and_unwanted_notifications_are_never_asked_for() {
        let mut talk = Conversation::default();
        assert!(talk
            .announced(&announce(EVENT_ADDED, FLAG_PRE_EXISTING, 1), true)
            .is_empty());
        assert!(talk
            .announced(&announce(EVENT_ADDED, 0, 2), false)
            .is_empty());
        assert!(talk.announced(&[0, 0, 4], true).is_empty());
        assert!(!talk.is_waiting());
    }

    #[test]
    fn a_change_shows_again_only_if_the_text_changed() {
        let mut talk = after_first();
        talk.announced(&announce(EVENT_MODIFIED, 0, 1), true);
        assert!(talk
            .answered(&answer(1, ["vn.zalo", "Mẹ", "", "Ăn cơm chưa?"]))
            .is_empty());
        talk.announced(&announce(EVENT_MODIFIED, 0, 1), true);
        assert_eq!(
            talk.answered(&answer(1, ["vn.zalo", "Mẹ", "", "Alo?"])),
            [Step::Show(zalo(1, "Alo?"))]
        );
    }

    #[test]
    fn read_on_the_phone_removes_it_here() {
        let mut talk = after_first();
        assert_eq!(
            talk.announced(&announce(EVENT_REMOVED, 0, 1), false),
            [Step::Remove(1)]
        );
        // Never shown here.
        assert!(talk
            .announced(&announce(EVENT_REMOVED, 0, 9), true)
            .is_empty());
    }

    #[test]
    fn silence_does_not_block_the_next_notification() {
        let mut talk = Conversation::default();
        talk.announced(&announce(EVENT_ADDED, 0, 1), true);
        talk.announced(&announce(EVENT_ADDED, FLAG_SILENT, 2), true);
        assert_eq!(talk.unanswered(), [Step::Ask(ask_notification(2))]);
        talk.answered(&answer(2, ["vn.zalo", "Mẹ", "", "Hai"]));
        // Without the name of the app the text is still shown.
        let expected = PhoneNotification {
            app: String::new(),
            is_silent: true,
            ..zalo(2, "Hai")
        };
        assert_eq!(talk.unanswered(), [Step::Show(expected)]);
    }

    #[test]
    fn a_late_answer_does_not_spoil_the_next_one() {
        let mut talk = after_first();
        talk.announced(&announce(EVENT_ADDED, 0, 2), true);
        talk.announced(&announce(EVENT_ADDED, 0, 3), true);
        talk.unanswered();
        for piece in answer(2, ["vn.zalo", "Mẹ", "", "Hai"]).chunks(20) {
            assert!(talk.answered(piece).is_empty());
        }
        assert_eq!(
            talk.answered(&answer(3, ["vn.zalo", "Mẹ", "", "Ba"])),
            [Step::Show(zalo(3, "Ba"))]
        );
    }

    #[test]
    fn removed_before_the_answer_is_not_shown() {
        let mut talk = after_first();
        talk.announced(&announce(EVENT_ADDED, 0, 2), true);
        assert!(talk
            .announced(&announce(EVENT_REMOVED, 0, 2), true)
            .is_empty());
        assert!(talk
            .answered(&answer(2, ["vn.zalo", "Mẹ", "", "Hai"]))
            .is_empty());
        // The next one is shown again.
        talk.announced(&announce(EVENT_ADDED, 0, 3), true);
        assert_eq!(
            talk.answered(&answer(3, ["vn.zalo", "Mẹ", "", "Ba"])),
            [Step::Show(zalo(3, "Ba"))]
        );
    }

    #[test]
    fn a_text_cut_inside_a_letter_stays_readable() {
        let whole = "Mẹ".as_bytes();
        let mut bytes = vec![TITLE, (whole.len() - 1) as u8, 0];
        bytes.extend(&whole[..whole.len() - 1]);
        assert_eq!(
            take_attribute(&mut bytes.as_slice()),
            Some((TITLE, "M".into()))
        );
    }
}
