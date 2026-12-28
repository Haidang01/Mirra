//! Messages drawn on the phone's screen while there is no picture, or a new phone has to pair.

use egui::{Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText};
use mirra_core::{AirPlayLink, AirPlayStatus, PhoneTrust, ResolvedLanguage};
use std::sync::Arc;
use tokio::sync::{watch, Notify};

/// Lets the phone window tell how the AirPlay connection is doing.
#[derive(Debug, Clone)]
pub struct AirPlayNotices {
    pub status: watch::Receiver<AirPlayStatus>,
    pub trust: watch::Receiver<PhoneTrust>,
    /// Name to pick on the iPhone.
    pub receiver_name: String,
    pub language: ResolvedLanguage,
    /// Told when the user clicks to get the picture. `None` if Mirra cannot start the mirroring.
    pub reconnect: Option<Arc<Notify>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    title: &'static str,
    pin: Option<String>,
    body: String,
}

impl AirPlayNotices {
    /// Without a picture the user cannot see where a click would land.
    pub(crate) fn has_picture(&self) -> bool {
        let status = self.status.borrow();
        status.link == AirPlayLink::Live && !status.screen_off
    }

    /// The phone that mirrors, or did last, for example `iPhone15,3`.
    pub(crate) fn phone_model(&self) -> Option<String> {
        self.status.borrow().model.clone()
    }

    /// The phone still listens, but shows nothing.
    pub(crate) fn is_screen_off(&self) -> bool {
        let status = self.status.borrow();
        status.link == AirPlayLink::Live && status.screen_off
    }

    /// The picture does not come from the phone that takes the touches.
    pub(crate) fn is_other_phone(&self) -> bool {
        *self.trust.borrow() == PhoneTrust::Other
    }

    /// The phone that belongs to this PC.
    pub(crate) fn is_known_phone(&self) -> bool {
        *self.trust.borrow() == PhoneTrust::Known
    }

    /// Asks for the picture. `false` if there is one, or Mirra cannot get it.
    pub(crate) fn ask_for_picture(&self) -> bool {
        let is_missing = {
            let status = self.status.borrow();
            status.link != AirPlayLink::Live && status.pin.is_none()
        };
        match &self.reconnect {
            Some(reconnect) if is_missing && self.is_known_phone() => {
                reconnect.notify_one();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn current(&self) -> Option<Notice> {
        let AirPlayStatus {
            link,
            screen_off,
            pin,
            ..
        } = self.status.borrow().clone();
        let pick = |vi, en| self.language.pick(vi, en);
        if pin.is_some() {
            return Some(Notice {
                title: pick("Nhập mã này trên iPhone", "Enter this code on the iPhone"),
                pin,
                body: pick("Mỗi iPhone chỉ phải nhập một lần", "Once for each iPhone").into(),
            });
        }
        let trust = *self.trust.borrow();
        if link == AirPlayLink::Live && trust == PhoneTrust::Other {
            return Some(Notice {
                title: pick("Đây là iPhone khác", "This is another iPhone"),
                pin: None,
                body: pick(
                    "Không điều khiển được. Muốn đổi máy: Cài đặt > Quên iPhone",
                    "It cannot be controlled. To change phones: Settings > Forget iPhone",
                )
                .into(),
            });
        }
        if link == AirPlayLink::Live && screen_off {
            return Some(Notice {
                title: pick("iPhone đang tắt màn hình", "The iPhone screen is off"),
                pin: None,
                body: pick("Bấm vào đây để bật lại", "Click here to turn it on").into(),
            });
        }
        let title = match link {
            AirPlayLink::Live => return None,
            AirPlayLink::Waiting => pick("Đang chờ iPhone", "Waiting for the iPhone"),
            AirPlayLink::Lost => pick("Đã mất hình từ iPhone", "The iPhone stopped mirroring"),
        };
        if self.reconnect.is_some() && trust == PhoneTrust::Known {
            return Some(Notice {
                title,
                pin: None,
                body: pick(
                    "Mở khóa iPhone rồi bấm vào đây",
                    "Unlock the iPhone, then click here",
                )
                .into(),
            });
        }
        let name = &self.receiver_name;
        Some(Notice {
            title: match trust {
                PhoneTrust::Missed => pick("Có thể đã chọn nhầm máy", "Maybe the wrong device"),
                _ => title,
            },
            pin: None,
            body: match self.language {
                ResolvedLanguage::Vi => {
                    format!("Trên iPhone: Trung tâm điều khiển > Phản chiếu màn hình > {name}")
                }
                ResolvedLanguage::En => {
                    format!("On the iPhone: Control Center > Screen Mirroring > {name}")
                }
            },
        })
    }
}

/// Draws a card in the middle of `screen`, sized to fit even the smallest window.
pub(crate) fn paint(ctx: &egui::Context, screen: Rect, notice: &Notice) {
    let width = (screen.width() * 0.88).min(320.0);
    let text = (width * 0.062).clamp(10.0, 16.0);
    egui::Area::new(egui::Id::new("mirra_notice"))
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(screen.center())
        .constrain(false)
        .interactable(false)
        // Drawn once, not animated: a fade would stop at its first, dim step.
        .fade_in(false)
        .show(ctx, |ui| {
            Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(18, 20, 26, 244))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(width - 20.0);
                    ui.with_layout(Layout::top_down(Align::Center), |ui| {
                        let line = |s: &str, size: f32, color| {
                            RichText::new(s)
                                .font(FontId::proportional(size))
                                .color(color)
                        };
                        ui.label(line(notice.title, text * 1.15, Color32::WHITE).strong());
                        if let Some(pin) = &notice.pin {
                            ui.label(line(pin, width * 0.3, Color32::WHITE));
                        }
                        let gray = Color32::from_rgb(188, 194, 206);
                        ui.label(line(&notice.body, text, gray));
                    });
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_wins_and_a_live_picture_stays_clear() {
        let (status, rx) = watch::channel(AirPlayStatus::default());
        let (trust, trust_rx) = watch::channel(PhoneTrust::New);
        let notices = AirPlayNotices {
            status: rx,
            receiver_name: "My PC".into(),
            language: ResolvedLanguage::Vi,
            reconnect: Some(Arc::default()),
            trust: trust_rx,
        };
        assert!(notices.current().unwrap().body.ends_with("My PC"));
        assert!(!notices.ask_for_picture());
        trust.send_replace(PhoneTrust::Known);
        assert!(notices.ask_for_picture());
        assert!(!notices.has_picture());
        status.send_modify(|s| s.pin = Some("0427".into()));
        assert_eq!(notices.current().unwrap().pin.as_deref(), Some("0427"));
        status.send_modify(|s| {
            s.pin = None;
            s.link = AirPlayLink::Live;
        });
        assert_eq!(notices.current(), None);
        assert!(notices.has_picture());
        trust.send_replace(PhoneTrust::Other);
        assert!(notices.is_other_phone());
        assert!(notices.current().is_some());
        trust.send_replace(PhoneTrust::Known);
        status.send_modify(|s| s.screen_off = true);
        assert!(notices.current().is_some());
        assert!(!notices.has_picture());
    }

    /// Every message must fit on the phone's screen in the smallest window.
    #[test]
    fn notices_fit_the_smallest_window() {
        for (link, screen_off, trust) in [
            (AirPlayLink::Waiting, false, PhoneTrust::New),
            (AirPlayLink::Lost, false, PhoneTrust::Missed),
            (AirPlayLink::Live, true, PhoneTrust::Known),
            (AirPlayLink::Live, false, PhoneTrust::Other),
        ] {
            for pin in [None, Some("0427".to_string())] {
                let (_status, rx) = watch::channel(AirPlayStatus {
                    link,
                    screen_off,
                    pin,
                    ..Default::default()
                });
                let (_trust, trust) = watch::channel(trust);
                let notices = AirPlayNotices {
                    trust,
                    status: rx,
                    receiver_name: "Mirra".into(),
                    language: ResolvedLanguage::Vi,
                    reconnect: None,
                };
                let screen = Rect::from_min_size(egui::pos2(8.0, 8.0), egui::vec2(158.0, 340.0));
                let ctx = egui::Context::default();
                let notice = notices.current().unwrap();
                // The first pass only measures.
                for _ in 0..2 {
                    let _ = ctx.run(egui::RawInput::default(), |ctx| {
                        paint(ctx, screen, &notice);
                    });
                }
                let rect = ctx.memory(|m| m.area_rect(egui::Id::new("mirra_notice")).unwrap());
                assert!(screen.contains_rect(rect), "{notice:?}: {rect:?}");
            }
        }
    }
}
