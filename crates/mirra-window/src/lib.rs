mod edge_swipe;
mod gpu;
pub mod hub;
pub mod i18n;
pub mod icon;
mod icon_art;
mod input_dispatch;
mod ios_ui;
mod layout;
mod notice;
mod phone_window;
mod pointer;
pub mod popup;
pub mod scheduler;
#[cfg(test)]
mod screenshot_gen;
mod turn;
mod wheel_scroll;

use crate::phone_window::{PhoneWindow, StandaloneMirrorApp, StandaloneMirrorPending};
use crate::scheduler::{FrameReadyNotifier, PresentModePolicy};
use mirra_core::config::RightClickAction;
use mirra_core::{
    AirPlayStatus, AvSyncTracker, InputBackend, MirraError, Result, ScreenSize, StreamingProfile,
    TelemetryTracker, VideoFrame,
};
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::sync::watch;
use winit::event_loop::{ControlFlow, EventLoop, EventLoopProxy};

pub use notice::AirPlayNotices;
pub use popup::Popup;

pub use hub::{
    run_control_hub_app, HubBackendCallbacks, HubDeviceEntry, HubDoctorSummary, HubMirrorLaunch,
    HubMirrorRequest,
};

#[derive(Debug, Clone)]
pub struct MirrorWindowOptions {
    pub title: String,
    pub ios_logical_size: ScreenSize,
    pub right_click_action: RightClickAction,
    pub enable_clipboard_sync: bool,
    pub default_height: f64,
    pub always_on_top: bool,
    /// Which iPhone the window looks like until the phone tells what it is.
    pub phone_model: Option<String>,
    /// Color of its frame.
    pub phone_color: Option<String>,
    pub present_policy: PresentModePolicy,
    pub streaming_profile: StreamingProfile,
    pub av_sync: Option<AvSyncTracker>,
    /// Messages about the AirPlay connection, when the picture comes from AirPlay.
    pub airplay: Option<AirPlayNotices>,
}

impl Default for MirrorWindowOptions {
    fn default() -> Self {
        Self {
            title: "Mirra Mirror".to_string(),
            ios_logical_size: ScreenSize::new(393, 852),
            right_click_action: RightClickAction::EdgeSwipeBack,
            enable_clipboard_sync: true,
            default_height: 840.0,
            always_on_top: false,
            phone_model: None,
            phone_color: None,
            present_policy: PresentModePolicy::LowLatencyMailbox,
            streaming_profile: StreamingProfile::Balanced,
            av_sync: None,
            airplay: None,
        }
    }
}

/// Runs the standalone realistic frameless floating iPhone Pro GPU mirror window (used by CLI
/// `mirra connect` and `mirra demo`).
pub fn run_mirror_window(
    options: MirrorWindowOptions,
    frame_rx: watch::Receiver<Option<VideoFrame>>,
    shutdown_tx: watch::Sender<bool>,
    input: Arc<dyn InputBackend>,
    telemetry: TelemetryTracker,
    rt_handle: Handle,
) -> Result<()> {
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .map_err(|e| MirraError::Window(e.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    if let Some(airplay) = &options.airplay {
        let proxy = proxy.clone();
        spawn_status_wakeup(
            &rt_handle,
            airplay.status.clone(),
            shutdown_tx.subscribe(),
            move || proxy.send_event(()).is_ok(),
        );
    }
    let frame_notifier = FrameReadyNotifier::new();
    spawn_frame_wakeup(
        &rt_handle,
        frame_rx.clone(),
        shutdown_tx.subscribe(),
        frame_notifier.clone(),
        move || proxy.send_event(()).is_ok(),
    );

    let mut app = StandaloneMirrorApp {
        pending: Some(StandaloneMirrorPending {
            options,
            frame_rx,
            shutdown_tx,
            input,
            telemetry,
            rt_handle,
            frame_notifier,
        }),
        phone: None,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| MirraError::Window(e.to_string()))?;

    if let Some(phone) = app.phone.take() {
        phone.shutdown();
    }
    Ok(())
}

pub(crate) fn spawn_frame_wakeup<F>(
    rt_handle: &Handle,
    mut wake_rx: watch::Receiver<Option<VideoFrame>>,
    mut wake_shutdown: watch::Receiver<bool>,
    notifier: FrameReadyNotifier,
    notify: F,
) where
    F: Fn() -> bool + Send + 'static,
{
    rt_handle.spawn(async move {
        loop {
            tokio::select! {
                res = wake_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    // Coalesce burst wakes via lock-free pending bit
                    if notifier.mark_ready_and_should_wake() && !notify() {
                        break;
                    }
                }
                res = wake_shutdown.changed() => {
                    if res.is_err() || *wake_shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    });
}

/// Redraws the phone window when the AirPlay connection changes, as no frame may come then.
pub(crate) fn spawn_status_wakeup(
    rt_handle: &Handle,
    mut status: watch::Receiver<AirPlayStatus>,
    mut shutdown: watch::Receiver<bool>,
    notify: impl Fn() -> bool + Send + 'static,
) {
    rt_handle.spawn(async move {
        loop {
            tokio::select! {
                changed = status.changed() => {
                    if changed.is_err() || !notify() {
                        break;
                    }
                }
                _ = shutdown.changed() => break,
            }
        }
    });
}

pub(crate) fn wake_proxy<T: 'static>(proxy: &EventLoopProxy<T>, event: T) -> bool {
    proxy.send_event(event).is_ok()
}
