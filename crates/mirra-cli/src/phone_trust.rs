//! Keeps telling whether the iPhone on the screen is the one that Mirra controls.

use mirra_core::{AirPlayLink, AirPlayStatus, InputBackend, KnownPhones, PhoneTrust};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

/// Nothing announces a change on the Bluetooth side.
const CHECK: Duration = Duration::from_secs(1);

pub fn follow(
    rt: &tokio::runtime::Handle,
    mut status: watch::Receiver<AirPlayStatus>,
    input: Arc<dyn InputBackend>,
    known: Arc<KnownPhones>,
    mut shutdown: watch::Receiver<bool>,
) -> watch::Receiver<PhoneTrust> {
    let (tell, trust) = watch::channel(PhoneTrust::New);
    rt.spawn(async move {
        loop {
            let now = judge(
                &status.borrow_and_update(),
                input.phone_id().as_deref(),
                &known,
            );
            let is_new = tell.send_if_modified(|old| std::mem::replace(old, now) != now);
            if is_new && now == PhoneTrust::Other {
                warn!("The picture comes from another iPhone: it is not controlled");
            } else if is_new {
                info!("The iPhone is now: {now:?}");
            }
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => break,
                changed = status.changed() => if changed.is_err() { break },
                () = tokio::time::sleep(CHECK) => {}
            }
        }
    });
    trust
}

fn judge(status: &AirPlayStatus, bluetooth: Option<&str>, known: &KnownPhones) -> PhoneTrust {
    let Some(bluetooth) = bluetooth else {
        return PhoneTrust::New;
    };
    match &status.phone {
        Some(airplay) if status.link == AirPlayLink::Live => known.meet(airplay, bluetooth),
        _ if status.link == AirPlayLink::Live => PhoneTrust::Other,
        _ => known.expect(bluetooth),
    }
}
