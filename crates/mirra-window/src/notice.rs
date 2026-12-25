//! Messages drawn on the phone's screen while there is no picture, or a new phone has to pair.

use egui::{Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText};
use mirra_core::{AirPlayLink, AirPlayStatus, ResolvedLanguage};
use tokio::sync::watch;

/// Lets the phone window tell how the AirPlay connection is doing.
#[derive(Debug, Clone)]
pub struct AirPlayNotices {
    pub status: watch::Receiver<AirPlayStatus>,
    /// Name to pick on the iPhone.
    pub receiver_name: String,
    pub language: ResolvedLanguage,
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

    /// The phone still listens, but shows nothing.
    pub(crate) fn is_screen_off(&self) -> bool {
        let status = self.status.borrow();
        status.link == AirPlayLink::Live && status.screen_off
    }

    pub(crate) fn current(&self) -> Option<Notice> {
        let AirPlayStatus {
            link,
            screen_off,
            pin,
        } = self.status.borrow().clone();
        let pick = |vi, en| self.language.pick(vi, en);
        if pin.is_some() {
            return Some(Notice {
                title: pick("Nhập mã này trên iPhone", "Enter this code on the iPhone"),
                pin,
                body: pick("Mỗi iPhone chỉ phải nhập một lần", "Once for each iPhone").into(),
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
        let name = &self.receiver_name;
        Some(Notice {
            title,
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
        let notices = AirPlayNotices {
            status: rx,
            receiver_name: "My PC".into(),
            language: ResolvedLanguage::Vi,
        };
        assert!(notices.current().unwrap().body.ends_with("My PC"));
        assert!(!notices.has_picture());
        status.send_modify(|s| s.pin = Some("0427".into()));
        assert_eq!(notices.current().unwrap().pin.as_deref(), Some("0427"));
        status.send_modify(|s| {
            s.pin = None;
            s.link = AirPlayLink::Live;
        });
        assert_eq!(notices.current(), None);
        assert!(notices.has_picture());
        status.send_modify(|s| s.screen_off = true);
        assert!(notices.current().is_some());
        assert!(!notices.has_picture());
    }

    /// Every message must fit on the phone's screen in the smallest window.
    #[test]
    fn notices_fit_the_smallest_window() {
        for (link, screen_off) in [
            (AirPlayLink::Waiting, false),
            (AirPlayLink::Lost, false),
            (AirPlayLink::Live, true),
        ] {
            for pin in [None, Some("0427".to_string())] {
                let (_status, rx) = watch::channel(AirPlayStatus {
                    link,
                    screen_off,
                    pin,
                });
                let notices = AirPlayNotices {
                    status: rx,
                    receiver_name: "Mirra".into(),
                    language: ResolvedLanguage::Vi,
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
