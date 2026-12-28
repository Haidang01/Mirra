use super::{PhoneWindow, PressState};
use crate::edge_swipe::{self, Move, Release};
use crate::input_dispatch::InputCommand;
use crate::layout::{ChassisHit, PhoneFrameLayout, PhoneOrientation};
use crate::pointer;
use mirra_core::config::RightClickAction;
use mirra_core::{ClockAnchor, HardwareButton, KeyAction, Point, RenderOutcome, ScreenSize};
use mirra_input::DesktopClipboard;
use std::time::{Duration, Instant};
use tracing::warn;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, ResizeDirection};

fn resize_cursor(direction: Option<ResizeDirection>) -> CursorIcon {
    match direction {
        Some(ResizeDirection::East | ResizeDirection::West) => CursorIcon::EwResize,
        Some(ResizeDirection::North | ResizeDirection::South) => CursorIcon::NsResize,
        Some(ResizeDirection::NorthEast | ResizeDirection::SouthWest) => CursorIcon::NeswResize,
        Some(ResizeDirection::NorthWest | ResizeDirection::SouthEast) => CursorIcon::NwseResize,
        None => CursorIcon::Default,
    }
}

impl PhoneWindow {
    /// The iPhone's gesture for going back.
    pub(crate) fn swipe_back(&self) {
        // Starts at the left edge of what the phone shows, which is another edge of the phone
        // itself in landscape.
        let size = self.options.ios_logical_size;
        let (shown, height) = if self.last_frame_landscape {
            (self.orientation, size.width.min(size.height))
        } else {
            (PhoneOrientation::Portrait, size.width.max(size.height))
        };
        let at = |x| {
            let view = Point::new(x, height as f64 * 0.5);
            PhoneFrameLayout::view_to_ios(view, size, shown)
        };
        self.input_dispatcher.send(InputCommand::Drag {
            from: at(4.0),
            to: at(180.0),
            duration_ms: 140,
        });
    }

    /// Handles a `WindowEvent` directed at this phone window.
    /// Returns `true` if the user requested closing this phone window.
    pub(crate) fn handle_event(&mut self, event: WindowEvent) -> bool {
        if let Some(position) = pointer::event_position(&self.window, &event) {
            self.cursor_pos = position;
        }
        match event {
            WindowEvent::CloseRequested => {
                self.shutdown();
                return true;
            }
            WindowEvent::Resized(new_size) => {
                self.gpu.resize(new_size.width, new_size.height);
                if let Some(long_px) = self.resize_state.take_sized_long_px() {
                    self.long_edge_logical = long_px as f64 / self.window.scale_factor();
                }
                self.refresh_monitor_refresh_rate();
                self.window.request_redraw();
            }
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.refresh_monitor_refresh_rate();
                self.sync_resize_limits();
            }
            WindowEvent::Focused(false) => {
                // Release any active press when window loses focus so iPhone touch never sticks
                self.release_touch();
                self.end_turn();
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos = (position.x, position.y);
                if self.turn.is_some() {
                    self.move_turn();
                    return false;
                }

                let hit = self.hit_test(position.x, position.y);
                let new_hover_close = if hit == ChassisHit::CloseButton {
                    1.0
                } else {
                    0.0
                };
                let new_hover_button = match hit {
                    ChassisHit::VolumeUp => 1.0,
                    ChassisHit::VolumeDown => 2.0,
                    ChassisHit::PowerLock => 3.0,
                    ChassisHit::MuteSwitch => 4.0,
                    _ => 0.0,
                };
                let visual_changed = (new_hover_close - self.hover_close).abs() > 0.01
                    || (new_hover_button - self.hover_button).abs() > 0.01;
                self.hover_close = new_hover_close;
                self.hover_button = new_hover_button;

                let resize = self.resize_direction(position.x, position.y);
                let cursor = match hit {
                    _ if resize.is_some() => resize_cursor(resize),
                    ChassisHit::CloseButton
                    | ChassisHit::MuteSwitch
                    | ChassisHit::VolumeUp
                    | ChassisHit::VolumeDown
                    | ChassisHit::PowerLock
                    | ChassisHit::HomeButton => CursorIcon::Pointer,
                    ChassisHit::BezelDrag => CursorIcon::Grab,
                    _ => CursorIcon::Default,
                };
                self.set_cursor(cursor);
                if visual_changed {
                    self.window.request_redraw();
                }

                self.move_edge_press();
                if let Some(press) = self.left_press.as_mut() {
                    if press.live_touch_active
                        && press.last_move_sent.elapsed() >= Duration::from_millis(8)
                    {
                        press.last_move_sent = Instant::now();
                        let pos = self.cursor_pos;
                        let ios_pt = self.window_to_ios_clamped(pos.0, pos.1);
                        self.telemetry.record_pointer_input();
                        self.input_dispatcher.send(InputCommand::TouchMove(ios_pt));
                    }
                }
            }
            // Where the mouse is means nothing on a turned phone.
            WindowEvent::MouseInput { state, button, .. } if self.turn.is_some() => {
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => _ = self.begin_turn(),
                    (MouseButton::Left, ElementState::Released) => self.end_turn(),
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { .. } if self.turn.is_some() => {}
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    if self.modifiers.alt_key() {
                        let _ = self.window.drag_window();
                        return false;
                    }

                    let hit = self.hit_test(self.cursor_pos.0, self.cursor_pos.1);
                    if self.modifiers.shift_key()
                        && !matches!(hit, ChassisHit::Outside | ChassisHit::CloseButton)
                        && self.begin_turn()
                    {
                        return false;
                    }

                    if let Some(direction) =
                        self.resize_direction(self.cursor_pos.0, self.cursor_pos.1)
                    {
                        let _ = self.window.drag_resize_window(direction);
                        return false;
                    }

                    match hit {
                        ChassisHit::CloseButton => {
                            self.shutdown();
                            return true;
                        }
                        ChassisHit::HomeButton => {
                            self.press_hardware_button(HardwareButton::Home);
                        }
                        ChassisHit::MuteSwitch => {
                            self.pressed_button = 4.0;
                            self.window.request_redraw();
                            self.press_hardware_button(HardwareButton::Mute);
                        }
                        ChassisHit::VolumeUp => {
                            self.pressed_button = 1.0;
                            self.window.request_redraw();
                            self.press_hardware_button(HardwareButton::VolumeUp);
                        }
                        ChassisHit::VolumeDown => {
                            self.pressed_button = 2.0;
                            self.window.request_redraw();
                            self.press_hardware_button(HardwareButton::VolumeDown);
                        }
                        ChassisHit::PowerLock => {
                            self.pressed_button = 3.0;
                            self.window.request_redraw();
                            self.press_hardware_button(HardwareButton::Lock);
                        }
                        ChassisHit::BezelDrag => {
                            if !self.begin_edge_press() {
                                let _ = self.window.drag_window();
                            }
                        }
                        ChassisHit::Screen(_, _) => {
                            let airplay = self.options.airplay.as_ref();
                            if airplay.is_some_and(|a| a.is_screen_off()) {
                                self.press_hardware_button(HardwareButton::Home);
                            } else if !airplay.is_some_and(|a| a.ask_for_picture())
                                && !self.begin_edge_press()
                            {
                                self.begin_touch(self.cursor_pos);
                            }
                        }
                        ChassisHit::Outside => {}
                    }
                }
                (MouseButton::Left, ElementState::Released) => {
                    if self.pressed_button != 0.0 {
                        self.pressed_button = 0.0;
                        self.window.request_redraw();
                    }
                    self.end_edge_press();
                    if let Some(press) = self.left_press.take() {
                        let end_pt =
                            self.window_to_ios_clamped(self.cursor_pos.0, self.cursor_pos.1);
                        let dx = self.cursor_pos.0 - press.win_start.0;
                        let dy = self.cursor_pos.1 - press.win_start.1;
                        let dist = (dx * dx + dy * dy).sqrt();
                        let elapsed_ms = press.started_at.elapsed().as_millis() as u64;
                        if dist < 8.0 && !self.last_frame_landscape {
                            let size = self.options.ios_logical_size;
                            self.last_click = Some((
                                press.ios_start.x / size.width.min(size.height) as f64,
                                press.ios_start.y / size.width.max(size.height) as f64,
                            ));
                        }
                        if press.live_touch_active {
                            self.input_dispatcher.send(InputCommand::TouchUp(end_pt));
                        } else if press.ctrl_held && dist >= 10.0 {
                            let scale = if dy < 0.0 {
                                (1.0 + (dist / 150.0)).min(2.5)
                            } else {
                                (1.0 - (dist / 220.0)).max(0.35)
                            };
                            self.input_dispatcher.send(InputCommand::Pinch {
                                center: press.ios_start,
                                scale,
                                velocity: 1.0,
                            });
                        } else if dist < 8.0 && elapsed_ms < 250 {
                            self.input_dispatcher
                                .send(InputCommand::Tap(press.ios_start));
                        } else {
                            self.input_dispatcher.send(InputCommand::Drag {
                                from: press.ios_start,
                                to: end_pt,
                                duration_ms: elapsed_ms.clamp(60, 1200),
                            });
                        }
                    }
                }
                (MouseButton::Right, ElementState::Pressed) => {
                    match self.options.right_click_action {
                        RightClickAction::EdgeSwipeBack => self.swipe_back(),
                        RightClickAction::Home => {
                            self.press_hardware_button(HardwareButton::Home);
                        }
                        // Opens when the button is let go, or that would choose an entry.
                        RightClickAction::Menu | RightClickAction::None => {}
                    }
                }
                (MouseButton::Right, ElementState::Released) => {
                    self.wants_menu = self.options.right_click_action == RightClickAction::Menu;
                }
                (MouseButton::Middle, ElementState::Pressed) => {
                    self.press_hardware_button(HardwareButton::Home);
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x as f64 * 45.0, y as f64 * 75.0),
                    MouseScrollDelta::PixelDelta(pos) => (pos.x, pos.y),
                };
                if let Some(center) = self.window_to_ios(self.cursor_pos.0, self.cursor_pos.1) {
                    if self.modifiers.control_key() {
                        let scale = if dy > 0.0 { 1.45 } else { 0.65 };
                        self.input_dispatcher.send(InputCommand::Pinch {
                            center,
                            scale,
                            velocity: 1.0,
                        });
                    } else {
                        let (ios_dx, ios_dy) = match self.orientation {
                            PhoneOrientation::Portrait => (dx, dy),
                            PhoneOrientation::LandscapeLeft => (-dy, dx),
                            PhoneOrientation::LandscapeRight => (dy, -dx),
                        };
                        let size = self.options.ios_logical_size;
                        self.input_dispatcher.send(InputCommand::Scroll {
                            at: center,
                            by: Point::new(ios_dx, ios_dy),
                            screen: ScreenSize::new(
                                size.width.min(size.height),
                                size.width.max(size.height),
                            ),
                        });
                    }
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if !text.is_empty() && !text.chars().all(|c| c.is_control()) {
                    self.input_dispatcher.send(InputCommand::TypeText(text));
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let ctrl = self.modifiers.control_key();
                let shift = self.modifiers.shift_key();
                let alt = self.modifiers.alt_key();

                if ctrl && !shift {
                    match &event.logical_key {
                        Key::Character(c) if c.eq_ignore_ascii_case("q") => {
                            self.shutdown();
                            return true;
                        }
                        Key::Character(c) if c == "=" || c == "+" => {
                            self.apply_phone_scale(70.0);
                            return false;
                        }
                        Key::Character(c) if c == "-" => {
                            self.apply_phone_scale(-70.0);
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("a") => {
                            self.input_dispatcher
                                .send(InputCommand::KeyAction(KeyAction::SelectAll));
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("x") => {
                            if self.options.enable_clipboard_sync {
                                self.input_dispatcher
                                    .send(InputCommand::ClipboardCutFromPhone);
                            } else {
                                self.input_dispatcher
                                    .send(InputCommand::KeyAction(KeyAction::Cut));
                            }
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("z") => {
                            self.input_dispatcher
                                .send(InputCommand::KeyAction(KeyAction::Undo));
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("y") => {
                            self.input_dispatcher
                                .send(InputCommand::KeyAction(KeyAction::Redo));
                            return false;
                        }
                        Key::Named(NamedKey::Space) => {
                            self.input_dispatcher
                                .send(InputCommand::KeyAction(KeyAction::NextKeyboard));
                            return false;
                        }
                        _ => {}
                    }
                }

                if ctrl && shift {
                    match &event.logical_key {
                        Key::Character(c) if c.eq_ignore_ascii_case("r") => {
                            self.rotate_next();
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("t") => {
                            self.toggle_always_on_top();
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("f") => {
                            self.toggle_hud_overlay();
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("h") => {
                            self.press_hardware_button(HardwareButton::Home);
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("a") => {
                            self.press_hardware_button(HardwareButton::AppSwitcher);
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("l") => {
                            self.press_hardware_button(HardwareButton::Lock);
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("s") => {
                            self.save_screenshot();
                            return false;
                        }
                        Key::Character(c) if c.eq_ignore_ascii_case("z") => {
                            self.input_dispatcher
                                .send(InputCommand::KeyAction(KeyAction::Redo));
                            return false;
                        }
                        Key::Named(NamedKey::ArrowUp) => {
                            self.press_hardware_button(HardwareButton::VolumeUp);
                            return false;
                        }
                        Key::Named(NamedKey::ArrowDown) => {
                            self.press_hardware_button(HardwareButton::VolumeDown);
                            return false;
                        }
                        _ => {}
                    }
                }

                if ctrl && !shift && self.options.enable_clipboard_sync {
                    if let Key::Character(c) = &event.logical_key {
                        if c.eq_ignore_ascii_case("c") && self.input.supports_clipboard() {
                            self.input_dispatcher
                                .send(InputCommand::ClipboardCopyFromPhone);
                            return false;
                        } else if c.eq_ignore_ascii_case("v") {
                            if let Ok(text) = DesktopClipboard::get_text() {
                                self.telemetry.record_typing_input();
                                self.input_dispatcher
                                    .send(InputCommand::ClipboardPasteToPhone(text));
                            }
                            return false;
                        }
                    }
                }

                match &event.logical_key {
                    Key::Named(NamedKey::Backspace) => {
                        self.telemetry.record_typing_input();
                        self.input_dispatcher
                            .send(InputCommand::TypeText("\u{0008}".to_string()));
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.telemetry.record_typing_input();
                        self.input_dispatcher
                            .send(InputCommand::TypeText("\n".to_string()));
                    }
                    Key::Named(NamedKey::Tab) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::Tab));
                    }
                    Key::Named(NamedKey::Delete) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::Delete));
                    }
                    Key::Named(NamedKey::ArrowLeft) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::ArrowLeft));
                    }
                    Key::Named(NamedKey::ArrowRight) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::ArrowRight));
                    }
                    Key::Named(NamedKey::ArrowUp) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::ArrowUp));
                    }
                    Key::Named(NamedKey::ArrowDown) if !ctrl => {
                        self.input_dispatcher
                            .send(InputCommand::KeyAction(KeyAction::ArrowDown));
                    }
                    Key::Named(NamedKey::Escape) => {
                        self.press_hardware_button(HardwareButton::Home);
                    }
                    Key::Named(NamedKey::F3) => {
                        self.press_hardware_button(HardwareButton::AppSwitcher);
                    }
                    _ => {
                        if !ctrl && !alt {
                            if let Some(text) = &event.text {
                                let s = text.to_string();
                                if !s.is_empty() && !s.chars().all(|c| c.is_control()) {
                                    self.telemetry.record_typing_input();
                                    self.input_dispatcher.send(InputCommand::TypeText(s));
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if self
                    .edge_press
                    .as_ref()
                    .is_some_and(|p| p.is_held(Instant::now()))
                {
                    self.end_edge_wait();
                }
                self.poll_latest_frame();
                self.refresh_title();

                let present_t0 = Instant::now();
                let pose = self.turned_pose();
                let hud_lines = if self.hud_overlay_enabled {
                    Some(self.hud_lines.as_slice())
                } else {
                    None
                };
                let notice = self.options.airplay.as_ref().and_then(|a| a.current());
                let scale_factor = self.window.scale_factor() as f32;
                match self.gpu.render(
                    &self.frame,
                    pose,
                    self.orientation,
                    self.hover_close,
                    self.hover_button,
                    self.pressed_button,
                    self.pending_present_id,
                    self.last_uploaded_id.is_some(),
                    hud_lines,
                    notice.as_ref(),
                    scale_factor,
                ) {
                    Ok(outcome) => {
                        let present_done = Instant::now();
                        let present_ms =
                            present_done.duration_since(present_t0).as_secs_f32() * 1000.0;
                        let mut source_dt_ms: Option<f32> = None;
                        if let RenderOutcome::NewFrameSubmitted(media_id) = outcome {
                            self.frame_pacer.on_presented(present_done);
                            if let Some((cur_ts, cur_hz)) = self.pending_present_source_ts.take() {
                                if let Some((prev_ts, prev_hz)) = self.last_presented_source_ts {
                                    if prev_hz == cur_hz && cur_hz > 0 {
                                        let delta = cur_ts.wrapping_sub(prev_ts);
                                        if delta > 0 && delta < (cur_hz as i64) * 2 {
                                            source_dt_ms = Some(
                                                (delta as f64 / cur_hz as f64 * 1000.0) as f32,
                                            );
                                        }
                                    }
                                }
                                self.last_presented_source_ts = Some((cur_ts, cur_hz));
                            }
                            if let Some(ingress_at) = self.pending_present_ingress.take() {
                                self.telemetry.record_frame_age(
                                    present_done
                                        .saturating_duration_since(ingress_at)
                                        .as_secs_f32()
                                        * 1000.0,
                                );
                            }
                            if let (Some(ref sync), Some(ntp_us)) =
                                (&self.av_sync, self.pending_present_ntp_us.take())
                            {
                                let dec = sync.update_video(ClockAnchor {
                                    epoch: media_id.epoch.max(1),
                                    provenance: self.pending_present_provenance,
                                    media_time_us: ntp_us,
                                    host_time_us: sync.host_time_us_at(present_done),
                                });
                                self.telemetry.set_av_sync_full(
                                    dec.state.as_str(),
                                    dec.offset_ms,
                                    Some(dec.drift_ppm),
                                );
                            }
                            self.pending_present_id = None;
                        }
                        self.telemetry.record_render_outcome_with_source_dt(
                            outcome,
                            present_ms,
                            source_dt_ms,
                        );
                    }
                    Err(e) => {
                        warn!("GPU render warning: {e}");
                    }
                }
            }
            _ => {}
        }
        false
    }
}

/// Touching with the left mouse button.
impl PhoneWindow {
    /// Puts the finger down where the window was clicked.
    fn begin_touch(&mut self, at: (f64, f64)) {
        let Some(ios_pt) = self.window_to_ios(at.0, at.1) else {
            return;
        };
        let ctrl_held = self.modifiers.control_key();
        let live_touch_active = self.input.supports_live_touch() && !ctrl_held;
        if live_touch_active {
            self.telemetry.record_pointer_input();
            self.input_dispatcher.send(InputCommand::TouchDown(ios_pt));
        }
        self.left_press = Some(PressState {
            win_start: at,
            ios_start: ios_pt,
            started_at: Instant::now(),
            last_move_sent: Instant::now(),
            ctrl_held,
            live_touch_active,
        });
    }

    fn view_to_ios(&self, view: Point) -> Point {
        PhoneFrameLayout::view_to_ios(view, self.options.ios_logical_size, self.orientation)
    }

    fn move_edge_press(&mut self) {
        let to = self.cursor_view();
        let Some(press) = self.edge_press.as_mut() else {
            return;
        };
        match press.moved(to, Instant::now()) {
            Move::Wait => {}
            Move::Begin { from, to } => {
                self.telemetry.record_pointer_input();
                let (from, to) = (self.view_to_ios(from), self.view_to_ios(to));
                self.input_dispatcher.send(InputCommand::TouchDown(from));
                self.input_dispatcher.send(InputCommand::TouchMove(to));
            }
            // The dispatcher drops moves that a newer one replaced.
            Move::Continue(to) => {
                let to = self.view_to_ios(to);
                self.input_dispatcher.send(InputCommand::TouchMove(to));
            }
            Move::NotASwipe => self.end_edge_wait(),
        }
    }

    /// The press was no swipe from an edge: do what it normally does.
    fn end_edge_wait(&mut self) {
        let Some(press) = self.edge_press.take() else {
            return;
        };
        if press.is_on_frame() {
            let _ = self.window.drag_window();
        } else {
            self.begin_touch(press.clicked_at);
        }
    }

    fn end_edge_press(&mut self) {
        let at = self.cursor_view();
        let Some(press) = self.edge_press.take() else {
            return;
        };
        match press.released(at, Instant::now()) {
            Release::Tap if press.is_on_frame() => {}
            // The release that follows lifts the finger.
            Release::Tap => self.begin_touch(press.clicked_at),
            Release::Lift(at) => {
                let at = self.view_to_ios(at);
                self.input_dispatcher.send(InputCommand::TouchUp(at));
            }
            Release::Finish { from, to } => {
                let (from, to) = (self.view_to_ios(from), self.view_to_ios(to));
                self.input_dispatcher.send(InputCommand::Drag {
                    from,
                    to,
                    duration_ms: edge_swipe::FINISH_MS,
                });
                self.input_dispatcher.send(InputCommand::TouchUp(to));
            }
        }
    }
}
