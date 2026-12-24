use super::hid_input::CoreDeviceInputBackend;
use super::{lock_hid, run_hid_op, HidChannelReconnector, LiveTouchCmd};
use idevice::services::core_device::hid::{
    DigitizerEdge, DigitizerEventType, DigitizerTarget, IndigoHidClient, UniversalHidServiceClient,
    TOUCHSCREEN_STATE_CONTACT, TOUCHSCREEN_STATE_RELEASE,
};
use idevice::ReadWrite;
use mirra_core::{Point, ScreenSize, TelemetryTracker};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, Mutex};
use tracing::debug;

/// Minimum interval between consecutive `TouchMove` RPCs over Wi-Fi `CdTunnel` (~55 Hz) so
/// fast mouse drags don't flood the shared userspace TCP/TLS-PSK tunnel while keeping full
/// 120 Hz zero-pacing responsiveness over USB.
const WIFI_TOUCH_MOVE_MIN_INTERVAL: Duration = Duration::from_millis(18);

/// Normalized screen strips where an inward drag triggers an iOS system edge-swipe via Indigo
/// (Top: Notification/Control Center, Bottom: Home/App Switcher, Left: Back). Taps, long-presses,
/// and tangential swipes inside these zones — including **Dynamic Island** (`ny ≈ 0.013..0.056`)
/// and the status bar — are routed to direct `uhid` touchscreen input via smart disambiguation.
const TOP_EDGE_MAX_NY: f64 = 0.055;
const BOTTOM_EDGE_MIN_NY: f64 = 0.95;
const LEFT_EDGE_MAX_NX: f64 = 0.04;

/// Inward travel (in iOS logical points) required to commit a pending edge touch as a system
/// edge-swipe gesture.
const EDGE_SWIPE_COMMIT_PT: f64 = 10.0;
/// Tangential or outward travel (in iOS logical points) that immediately commits to direct `uhid`
/// touch (e.g., swiping left/right on Dynamic Island to hide/switch a Live Activity).
const DIRECT_TOUCH_COMMIT_PT: f64 = 8.0;
/// Inward component must dominate tangential movement by this ratio to count as an edge-swipe.
const EDGE_SWIPE_DIRECTION_RATIO: f64 = 1.15;
/// Holding still inside an edge zone for this duration commits to direct `uhid` touch so
/// long-pressing Dynamic Island expands Live Activities / media controls smoothly.
const EDGE_HOLD_DIRECT_TIMEOUT: Duration = Duration::from_millis(120);
/// Brief dwell between `CONTACT` and `RELEASE` for a quick deferred tap inside an edge zone so
/// SpringBoard / Dynamic Island always samples both states across distinct scan frames.
const DEFERRED_TAP_DWELL: Duration = Duration::from_millis(30);

type UhidSlot = Arc<Mutex<UniversalHidServiceClient<Box<dyn ReadWrite>>>>;
type IndigoSlot = Arc<Mutex<Option<IndigoHidClient<Box<dyn ReadWrite>>>>>;

#[derive(Debug, Clone, Copy)]
struct PendingEdgeTouch {
    edge: DigitizerEdge,
    start_pt: Point,
    start_norm: (f64, f64),
    deadline: tokio::time::Instant,
    t0: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EdgeDisambiguation {
    Undecided,
    CommitEdge(DigitizerEdge),
    CommitDirectTouch,
}

#[inline]
fn edge_candidate_for_norm(nx: f64, ny: f64) -> Option<DigitizerEdge> {
    if ny >= BOTTOM_EDGE_MIN_NY {
        Some(DigitizerEdge::Bottom)
    } else if ny <= TOP_EDGE_MAX_NY {
        Some(DigitizerEdge::Top)
    } else if nx <= LEFT_EDGE_MAX_NX {
        Some(DigitizerEdge::Left)
    } else {
        None
    }
}

#[inline]
fn edge_start_norm(edge: DigitizerEdge, norm: (f64, f64)) -> (f64, f64) {
    match edge {
        DigitizerEdge::Bottom => (norm.0, 0.995),
        DigitizerEdge::Top => (norm.0, 0.005),
        DigitizerEdge::Left => (0.005, norm.1),
        DigitizerEdge::Right => (0.995, norm.1),
        DigitizerEdge::None => norm,
    }
}

fn classify_edge_drag(edge: DigitizerEdge, start: Point, cur: Point) -> EdgeDisambiguation {
    let dx = cur.x - start.x;
    let dy = cur.y - start.y;
    let (inward, tangential) = match edge {
        DigitizerEdge::Top => (dy, dx.abs()),
        DigitizerEdge::Bottom => (-dy, dx.abs()),
        DigitizerEdge::Left => (dx, dy.abs()),
        DigitizerEdge::Right => (-dx, dy.abs()),
        DigitizerEdge::None => return EdgeDisambiguation::CommitDirectTouch,
    };
    if inward >= EDGE_SWIPE_COMMIT_PT && inward >= tangential * EDGE_SWIPE_DIRECTION_RATIO {
        return EdgeDisambiguation::CommitEdge(edge);
    }
    let dist = dx.hypot(dy);
    if tangential >= DIRECT_TOUCH_COMMIT_PT
        || inward <= -DIRECT_TOUCH_COMMIT_PT
        || (dist >= EDGE_SWIPE_COMMIT_PT && inward < tangential * EDGE_SWIPE_DIRECTION_RATIO)
    {
        return EdgeDisambiguation::CommitDirectTouch;
    }
    EdgeDisambiguation::Undecided
}

#[allow(clippy::too_many_arguments)]
async fn send_uhid_touch(
    uhid_w: &UhidSlot,
    reconnector: &HidChannelReconnector,
    hid_stop_rx: &mut watch::Receiver<bool>,
    op_timeout: Duration,
    sz: ScreenSize,
    pt: Point,
    state: u8,
    stage: &'static str,
    retry_stage: Option<&'static str>,
) -> bool {
    let (x, y) = CoreDeviceInputBackend::to_hid_xy_with_size(sz, pt);
    let ok = match lock_hid(uhid_w, hid_stop_rx, stage).await {
        Ok(mut u) => run_hid_op(
            hid_stop_rx,
            op_timeout,
            stage,
            u.send_touchscreen(state, x, y, None),
        )
        .await
        .is_ok(),
        Err(_) => false,
    };
    if ok || *hid_stop_rx.borrow() {
        return ok;
    }
    if reconnector.reopen_uhid(uhid_w, hid_stop_rx).await {
        if let Some(r_stage) = retry_stage {
            if let Ok(mut u) = lock_hid(uhid_w, hid_stop_rx, r_stage).await {
                return run_hid_op(
                    hid_stop_rx,
                    op_timeout,
                    r_stage,
                    u.send_touchscreen(state, x, y, None),
                )
                .await
                .is_ok();
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
async fn send_indigo_edge(
    indigo_w: &IndigoSlot,
    reconnector: &HidChannelReconnector,
    hid_stop_rx: &mut watch::Receiver<bool>,
    op_timeout: Duration,
    norm: (f64, f64),
    event_type: DigitizerEventType,
    edge: DigitizerEdge,
    stage: &'static str,
) -> bool {
    let mut ok = false;
    if let Ok(mut guard) = lock_hid(indigo_w, hid_stop_rx, stage).await {
        if let Some(ind) = guard.as_mut() {
            ok = run_hid_op(
                hid_stop_rx,
                op_timeout,
                stage,
                ind.send_digitizer(norm, None, event_type, edge, DigitizerTarget::MainScreen),
            )
            .await
            .is_ok();
        }
    }
    if !ok && !*hid_stop_rx.borrow() {
        reconnector.reopen_indigo(indigo_w, hid_stop_rx).await;
    }
    ok
}

/// Spawns the strict-FIFO live-touch worker so Down -> Move -> Up never reorder, with smart edge
/// disambiguation (so Dynamic Island / status-bar taps, long-presses, and horizontal swipes work
/// alongside system edge-swipes), Wi-Fi move pacing (~55 Hz), per-event timeouts, and immediate
/// in-place HID/Indigo channel self-healing (no video/audio interruption).
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_live_touch_worker(
    uhid_w: UhidSlot,
    indigo_w: IndigoSlot,
    reconnector: Arc<HidChannelReconnector>,
    tel_w: TelemetryTracker,
    mut hid_stop_rx: watch::Receiver<bool>,
    sz: ScreenSize,
    mut touch_rx: mpsc::UnboundedReceiver<LiveTouchCmd>,
) {
    tokio::spawn(async move {
        let mut down_active = false;
        let mut last_pt = Point::new(0.0, 0.0);
        let mut active_edge = DigitizerEdge::None;
        let mut pending_edge: Option<PendingEdgeTouch> = None;
        let is_wifi = reconnector.is_wifi();
        let op_timeout = if is_wifi {
            Duration::from_millis(1200)
        } else {
            Duration::from_millis(800)
        };
        let mut last_move_sent_at = Instant::now() - WIFI_TOUCH_MOVE_MIN_INTERVAL;

        let w = sz.width.max(1) as f64;
        let h = sz.height.max(1) as f64;

        let to_norm =
            |pt: Point| -> (f64, f64) { ((pt.x / w).clamp(0.0, 1.0), (pt.y / h).clamp(0.0, 1.0)) };

        loop {
            let cmd = if let Some(pending) = pending_edge {
                let hold_timer = tokio::time::sleep_until(pending.deadline);
                tokio::pin!(hold_timer);
                tokio::select! {
                    biased;
                    changed = hid_stop_rx.changed() => {
                        if changed.is_err() || *hid_stop_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    maybe = touch_rx.recv() => {
                        match maybe {
                            Some(c) => c,
                            None => break,
                        }
                    }
                    _ = &mut hold_timer => {
                        // User held still inside an edge zone (e.g. long-pressing Dynamic Island)
                        // -> commit to continuous direct `uhid` contact.
                        pending_edge = None;
                        debug!(
                            "Edge hold timeout ({:?}) -> committing direct uhid contact at ({:.1},{:.1})",
                            pending.edge, pending.start_pt.x, pending.start_pt.y
                        );
                        let ok = send_uhid_touch(
                            &uhid_w,
                            &reconnector,
                            &mut hid_stop_rx,
                            op_timeout,
                            sz,
                            pending.start_pt,
                            TOUCHSCREEN_STATE_CONTACT,
                            "touch_down_hold",
                            Some("touch_down_retry"),
                        )
                        .await;
                        down_active = ok;
                        active_edge = DigitizerEdge::None;
                        last_pt = pending.start_pt;
                        last_move_sent_at = Instant::now();
                        tel_w.record_input_rtt(pending.t0.elapsed().as_secs_f32() * 1000.0);
                        continue;
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    changed = hid_stop_rx.changed() => {
                        if changed.is_err() || *hid_stop_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    maybe = touch_rx.recv() => {
                        match maybe {
                            Some(c) => c,
                            None => break,
                        }
                    }
                }
            };
            if *hid_stop_rx.borrow() {
                break;
            }
            match cmd {
                LiveTouchCmd::Down(pt) => {
                    let t0 = Instant::now();
                    last_pt = pt;
                    pending_edge = None;
                    active_edge = DigitizerEdge::None;

                    let (nx, ny) = to_norm(pt);
                    if let Some(edge) = edge_candidate_for_norm(nx, ny) {
                        // Defer commitment briefly so quick taps, long-presses, and horizontal
                        // swipes on Dynamic Island / status bar / edge buttons go to `uhid`,
                        // while clear inward drags trigger Indigo system edge-swipes.
                        down_active = false;
                        pending_edge = Some(PendingEdgeTouch {
                            edge,
                            start_pt: pt,
                            start_norm: (nx, ny),
                            deadline: tokio::time::Instant::now() + EDGE_HOLD_DIRECT_TIMEOUT,
                            t0,
                        });
                        continue;
                    }

                    down_active = send_uhid_touch(
                        &uhid_w,
                        &reconnector,
                        &mut hid_stop_rx,
                        op_timeout,
                        sz,
                        pt,
                        TOUCHSCREEN_STATE_CONTACT,
                        "touch_down",
                        Some("touch_down_retry"),
                    )
                    .await;
                    last_move_sent_at = Instant::now();
                    tel_w.record_input_rtt(t0.elapsed().as_secs_f32() * 1000.0);
                }
                LiveTouchCmd::Move(mut pt) => {
                    // Coalesce move backlog while preserving any trailing Up/Down edge event
                    let mut deferred_up: Option<Point> = None;
                    while let Ok(next) = touch_rx.try_recv() {
                        match next {
                            LiveTouchCmd::Move(newer) => pt = newer,
                            LiveTouchCmd::Up(up_pt) => {
                                deferred_up = Some(up_pt);
                                break;
                            }
                            LiveTouchCmd::Down(d_pt) => {
                                pt = d_pt;
                                break;
                            }
                        }
                    }

                    // Resolve any pending edge disambiguation before pacing or sending moves
                    if let Some(pending) = pending_edge {
                        let probe_pt = deferred_up.unwrap_or(pt);
                        match classify_edge_drag(pending.edge, pending.start_pt, probe_pt) {
                            EdgeDisambiguation::CommitEdge(edge) => {
                                pending_edge = None;
                                let start_norm = edge_start_norm(edge, pending.start_norm);
                                debug!(
                                    "Indigo edge Start edge={:?} norm=({:.3},{:.3})",
                                    edge, start_norm.0, start_norm.1
                                );
                                let ok = send_indigo_edge(
                                    &indigo_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    start_norm,
                                    DigitizerEventType::Start,
                                    edge,
                                    "touch_down_edge",
                                )
                                .await;
                                down_active = ok;
                                active_edge = if ok { edge } else { DigitizerEdge::None };
                                last_pt = pending.start_pt;
                                last_move_sent_at = Instant::now();
                                tel_w.record_input_rtt(pending.t0.elapsed().as_secs_f32() * 1000.0);
                            }
                            EdgeDisambiguation::CommitDirectTouch => {
                                pending_edge = None;
                                debug!(
                                    "Edge tangential/outward move ({:?}) -> direct uhid drag from ({:.1},{:.1})",
                                    pending.edge, pending.start_pt.x, pending.start_pt.y
                                );
                                let ok = send_uhid_touch(
                                    &uhid_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    sz,
                                    pending.start_pt,
                                    TOUCHSCREEN_STATE_CONTACT,
                                    "touch_down_direct",
                                    Some("touch_down_retry"),
                                )
                                .await;
                                down_active = ok;
                                active_edge = DigitizerEdge::None;
                                last_pt = pending.start_pt;
                                last_move_sent_at = Instant::now();
                                tel_w.record_input_rtt(pending.t0.elapsed().as_secs_f32() * 1000.0);
                            }
                            EdgeDisambiguation::Undecided => {
                                if let Some(up_pt) = deferred_up {
                                    // Quick tap with minor cursor jitter inside an edge zone!
                                    pending_edge = None;
                                    debug!(
                                        "Edge quick tap ({:?}) -> direct uhid tap at ({:.1},{:.1})",
                                        pending.edge, pending.start_pt.x, pending.start_pt.y
                                    );
                                    if send_uhid_touch(
                                        &uhid_w,
                                        &reconnector,
                                        &mut hid_stop_rx,
                                        op_timeout,
                                        sz,
                                        pending.start_pt,
                                        TOUCHSCREEN_STATE_CONTACT,
                                        "touch_tap_down",
                                        Some("touch_down_retry"),
                                    )
                                    .await
                                    {
                                        tokio::time::sleep(DEFERRED_TAP_DWELL).await;
                                        let _ = send_uhid_touch(
                                            &uhid_w,
                                            &reconnector,
                                            &mut hid_stop_rx,
                                            op_timeout,
                                            sz,
                                            up_pt,
                                            TOUCHSCREEN_STATE_RELEASE,
                                            "touch_tap_up",
                                            Some("touch_up_retry"),
                                        )
                                        .await;
                                    }
                                    tel_w.record_input_rtt(
                                        pending.t0.elapsed().as_secs_f32() * 1000.0,
                                    );
                                }
                                continue;
                            }
                        }
                    }

                    // On Wi-Fi, pace pure Move RPCs to ~55 Hz (never delaying an Up edge!)
                    // so fast drags don't flood the shared TLS-PSK CdTunnel.
                    if is_wifi
                        && deferred_up.is_none()
                        && last_move_sent_at.elapsed() < WIFI_TOUCH_MOVE_MIN_INTERVAL
                    {
                        let wait = WIFI_TOUCH_MOVE_MIN_INTERVAL
                            .saturating_sub(last_move_sent_at.elapsed());
                        let deadline = tokio::time::Instant::now() + wait;
                        loop {
                            let sleep = tokio::time::sleep_until(deadline);
                            tokio::pin!(sleep);
                            tokio::select! {
                                biased;
                                changed = hid_stop_rx.changed() => {
                                    if changed.is_err() || *hid_stop_rx.borrow() {
                                        break;
                                    }
                                }
                                maybe = touch_rx.recv() => {
                                    match maybe {
                                        Some(LiveTouchCmd::Move(newer)) => pt = newer,
                                        Some(LiveTouchCmd::Up(up_pt)) => {
                                            deferred_up = Some(up_pt);
                                            break;
                                        }
                                        Some(LiveTouchCmd::Down(d_pt)) => {
                                            pt = d_pt;
                                            break;
                                        }
                                        None => break,
                                    }
                                }
                                _ = &mut sleep => break,
                            }
                        }
                    }

                    if down_active {
                        last_pt = pt;
                        if active_edge != DigitizerEdge::None {
                            let norm = to_norm(pt);
                            if !send_indigo_edge(
                                &indigo_w,
                                &reconnector,
                                &mut hid_stop_rx,
                                op_timeout,
                                norm,
                                DigitizerEventType::Position,
                                active_edge,
                                "touch_move_edge",
                            )
                            .await
                            {
                                down_active = false;
                                active_edge = DigitizerEdge::None;
                            }
                        } else if !send_uhid_touch(
                            &uhid_w,
                            &reconnector,
                            &mut hid_stop_rx,
                            op_timeout,
                            sz,
                            pt,
                            TOUCHSCREEN_STATE_CONTACT,
                            "touch_move",
                            None,
                        )
                        .await
                        {
                            down_active = false;
                        }
                        last_move_sent_at = Instant::now();
                    }

                    if let Some(up_pt) = deferred_up {
                        if down_active {
                            last_pt = up_pt;
                            if active_edge != DigitizerEdge::None {
                                let norm = to_norm(up_pt);
                                let _ = send_indigo_edge(
                                    &indigo_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    norm,
                                    DigitizerEventType::End,
                                    active_edge,
                                    "touch_up_edge",
                                )
                                .await;
                            } else {
                                let _ = send_uhid_touch(
                                    &uhid_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    sz,
                                    up_pt,
                                    TOUCHSCREEN_STATE_RELEASE,
                                    "touch_up",
                                    Some("touch_up_retry"),
                                )
                                .await;
                            }
                        }
                        down_active = false;
                        active_edge = DigitizerEdge::None;
                    }
                }
                LiveTouchCmd::Up(pt) => {
                    if let Some(pending) = pending_edge.take() {
                        match classify_edge_drag(pending.edge, pending.start_pt, pt) {
                            EdgeDisambiguation::CommitEdge(edge) => {
                                // Fast flick directly from Down -> Up across the edge threshold
                                let start_norm = edge_start_norm(edge, pending.start_norm);
                                let end_norm = to_norm(pt);
                                if send_indigo_edge(
                                    &indigo_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    start_norm,
                                    DigitizerEventType::Start,
                                    edge,
                                    "touch_down_edge",
                                )
                                .await
                                {
                                    let _ = send_indigo_edge(
                                        &indigo_w,
                                        &reconnector,
                                        &mut hid_stop_rx,
                                        op_timeout,
                                        end_norm,
                                        DigitizerEventType::End,
                                        edge,
                                        "touch_up_edge",
                                    )
                                    .await;
                                }
                            }
                            EdgeDisambiguation::Undecided
                            | EdgeDisambiguation::CommitDirectTouch => {
                                // Clean tap on Dynamic Island, status bar, or edge button
                                debug!(
                                    "Edge tap ({:?}) -> direct uhid tap at ({:.1},{:.1})",
                                    pending.edge, pending.start_pt.x, pending.start_pt.y
                                );
                                if send_uhid_touch(
                                    &uhid_w,
                                    &reconnector,
                                    &mut hid_stop_rx,
                                    op_timeout,
                                    sz,
                                    pending.start_pt,
                                    TOUCHSCREEN_STATE_CONTACT,
                                    "touch_tap_down",
                                    Some("touch_down_retry"),
                                )
                                .await
                                {
                                    tokio::time::sleep(DEFERRED_TAP_DWELL).await;
                                    let _ = send_uhid_touch(
                                        &uhid_w,
                                        &reconnector,
                                        &mut hid_stop_rx,
                                        op_timeout,
                                        sz,
                                        pt,
                                        TOUCHSCREEN_STATE_RELEASE,
                                        "touch_tap_up",
                                        Some("touch_up_retry"),
                                    )
                                    .await;
                                }
                            }
                        }
                        tel_w.record_input_rtt(pending.t0.elapsed().as_secs_f32() * 1000.0);
                        down_active = false;
                        active_edge = DigitizerEdge::None;
                        continue;
                    }

                    if down_active {
                        last_pt = pt;
                        if active_edge != DigitizerEdge::None {
                            let norm = to_norm(pt);
                            debug!(
                                "Indigo edge End edge={:?} norm=({:.3},{:.3})",
                                active_edge, norm.0, norm.1
                            );
                            let _ = send_indigo_edge(
                                &indigo_w,
                                &reconnector,
                                &mut hid_stop_rx,
                                op_timeout,
                                norm,
                                DigitizerEventType::End,
                                active_edge,
                                "touch_up_edge",
                            )
                            .await;
                        } else {
                            let _ = send_uhid_touch(
                                &uhid_w,
                                &reconnector,
                                &mut hid_stop_rx,
                                op_timeout,
                                sz,
                                pt,
                                TOUCHSCREEN_STATE_RELEASE,
                                "touch_up",
                                Some("touch_up_retry"),
                            )
                            .await;
                        }
                    }
                    down_active = false;
                    active_edge = DigitizerEdge::None;
                }
            }
        }
        // Best-effort release on session teardown so touch never remains stuck pressed
        if down_active {
            if active_edge != DigitizerEdge::None {
                let norm = to_norm(last_pt);
                if let Ok(mut guard) =
                    tokio::time::timeout(Duration::from_millis(120), indigo_w.lock()).await
                {
                    if let Some(ind) = guard.as_mut() {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(150),
                            ind.send_digitizer(
                                norm,
                                None,
                                DigitizerEventType::End,
                                active_edge,
                                DigitizerTarget::MainScreen,
                            ),
                        )
                        .await;
                    }
                }
            } else {
                let (x, y) = CoreDeviceInputBackend::to_hid_xy_with_size(sz, last_pt);
                if let Ok(mut u) =
                    tokio::time::timeout(Duration::from_millis(120), uhid_w.lock()).await
                {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(150),
                        u.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, x, y, None),
                    )
                    .await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_island_and_edge_zones_detect_candidates_accurately() {
        // Dynamic Island center on iPhone 15/16 Pro (393x852 -> ~ny=0.035)
        assert_eq!(
            edge_candidate_for_norm(0.50, 0.035),
            Some(DigitizerEdge::Top)
        );
        // Status bar top-right Control Center pull zone
        assert_eq!(
            edge_candidate_for_norm(0.88, 0.025),
            Some(DigitizerEdge::Top)
        );
        // Bottom Home Bar / bottom tab bar
        assert_eq!(
            edge_candidate_for_norm(0.50, 0.97),
            Some(DigitizerEdge::Bottom)
        );
        // Far-left edge Back zone
        assert_eq!(
            edge_candidate_for_norm(0.02, 0.50),
            Some(DigitizerEdge::Left)
        );
        // Normal interior screen -> immediate direct touch (no disambiguation delay)
        assert_eq!(edge_candidate_for_norm(0.50, 0.50), None);
        assert_eq!(edge_candidate_for_norm(0.50, 0.08), None);
    }

    #[test]
    fn disambiguates_dynamic_island_tap_and_swipe_from_notification_pulldown() {
        let start = Point::new(196.0, 30.0);

        // Minor hand jitter during tap stays Undecided (resolves as direct uhid tap on Up)
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Top, start, Point::new(198.0, 33.0)),
            EdgeDisambiguation::Undecided
        );
        // Horizontal swipe on Dynamic Island (hide/switch Live Activity) -> direct uhid touch
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Top, start, Point::new(182.0, 32.0)),
            EdgeDisambiguation::CommitDirectTouch
        );
        // Clear pull-down from top edge (Notification Center / Control Center) -> Indigo Edge::Top
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Top, start, Point::new(198.0, 44.0)),
            EdgeDisambiguation::CommitEdge(DigitizerEdge::Top)
        );
    }

    #[test]
    fn disambiguates_bottom_and_left_edge_swipes_from_taps() {
        // Bottom edge: tap jitter vs upward Home swipe vs horizontal drag
        let bot = Point::new(196.0, 830.0);
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Bottom, bot, Point::new(197.0, 827.0)),
            EdgeDisambiguation::Undecided
        );
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Bottom, bot, Point::new(198.0, 815.0)),
            EdgeDisambiguation::CommitEdge(DigitizerEdge::Bottom)
        );
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Bottom, bot, Point::new(212.0, 829.0)),
            EdgeDisambiguation::CommitDirectTouch
        );

        // Left edge: vertical scroll vs rightward Back swipe
        let left = Point::new(10.0, 420.0);
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Left, left, Point::new(11.0, 435.0)),
            EdgeDisambiguation::CommitDirectTouch
        );
        assert_eq!(
            classify_edge_drag(DigitizerEdge::Left, left, Point::new(24.0, 422.0)),
            EdgeDisambiguation::CommitEdge(DigitizerEdge::Left)
        );
    }
}
