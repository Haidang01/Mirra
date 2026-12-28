//! Starts the mirroring from this PC, and what happens when the iPhone stops it.

use mirra_core::control_center::{self, Spot};
use mirra_core::{
    AirPlayLink, AirPlayStatus, HardwareButton, InputBackend, KnownPhones, MirraConfig, PhoneTrust,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, timeout};
use tracing::{info, warn};

/// A picture that ends this soon after Mirra brought it back was ended by the user.
const UNWANTED: Duration = Duration::from_secs(30);
/// A picture that ends this soon after the list of receivers was opened was ended by the user.
const CHOOSING: Duration = Duration::from_secs(15);
/// How long after the start the iPhone may take to connect over Bluetooth, and to take touches then.
const ARRIVING: Duration = pause(60_000);
const SETTLING: Duration = pause(3000);
/// The iPhone's animations: to the Home Screen, opening Control Center.
const GOING_HOME: Duration = pause(900);
const OPENING: Duration = pause(1100);
/// From the touch on Screen Mirroring until the iPhone looks this PC up (up to 1.5 s seen), and until
/// it lists it.
const LOOKING_UP: Duration = pause(3000);
const LISTING: Duration = pause(1200);
/// From the choice on the iPhone to the first picture.
const CONNECTING: Duration = pause(10_000);
/// The list of receivers, and then Control Center, going away.
const CLOSING: Duration = pause(900);

const fn pause(ms: u64) -> Duration {
    Duration::from_millis(if cfg!(test) { ms / 50 } else { ms })
}

pub struct AfterDrop {
    pub status: watch::Receiver<AirPlayStatus>,
    /// When a phone last opened its list of receivers.
    pub lookups: watch::Receiver<Option<Instant>>,
    pub input: Arc<dyn InputBackend>,
    pub known: Arc<KnownPhones>,
    /// Told when the user asks for the picture.
    pub wish: Arc<Notify>,
}

impl AfterDrop {
    /// Starts the mirroring. Then pauses the iPhone's music each time the picture is lost, because iOS would play it on out
    /// loud, and brings the picture back. Ends when the connection is closed on this PC.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        tokio::select! {
            // Closing the connection here ends the picture too, so it is looked at first.
            biased;
            _ = shutdown.wait_for(|stop| *stop) => {}
            () = self.follow(MirraConfig::load_or_default) => {}
        }
    }

    async fn follow(mut self, config: impl Fn() -> MirraConfig) {
        let mut live_since: Option<Instant> = None;
        let mut brought_back = false;
        let mut screen_was_off = false;
        let first = config();
        // Spots learned later count from the next connection on: only then does this PC stand first
        // in the list, see `announced_name`.
        let is_listed_first = first.screen_mirroring_spots.is_some();
        if first.reconnect_automatically && is_listed_first {
            self.wait_for_iphone().await;
        }
        loop {
            let is_wanted = tokio::select! {
                changed = self.status.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    false
                }
                () = self.wish.notified() => true,
            };
            let (is_live, screen_off) = {
                let status = self.status.borrow_and_update();
                (status.link == AirPlayLink::Live, status.screen_off)
            };
            if is_live {
                live_since.get_or_insert_with(Instant::now);
                screen_was_off = screen_off;
                continue;
            }
            let mut try_again = is_wanted;
            if let Some(since) = live_since.take() {
                let lasted = since.elapsed();
                info!(
                    "The iPhone stopped mirroring after {} s (screen off: {screen_was_off}, Bluetooth: {:?})",
                    lasted.as_secs(),
                    self.input.is_connected()
                );
                let mirrored = self.status.borrow().phone.clone();
                let is_mine = mirrored
                    .zip(self.input.phone_id())
                    .is_some_and(|(airplay, bluetooth)| self.known.is_pair(&airplay, &bluetooth));
                if !is_mine {
                    continue;
                }
                let config = config();
                if config.pause_music_on_drop {
                    self.pause_music().await;
                }
                let was_chosen = self
                    .lookups
                    .borrow()
                    .is_some_and(|t| t.elapsed() < CHOOSING);
                // A dark or locked iPhone does not take touches.
                try_again |= config.reconnect_automatically
                    && !screen_was_off
                    && !was_chosen
                    && !(brought_back && lasted < UNWANTED);
                brought_back = false;
            }
            if try_again && is_listed_first {
                if let Some(spots) = config().screen_mirroring_spots {
                    brought_back = self.is_in_reach().await && self.bring_back(spots).await;
                }
            }
        }
    }

    /// Asks for the picture once the iPhone takes touches, if it comes soon.
    async fn wait_for_iphone(&self) {
        if self.arrives().await {
            self.wish.notify_one();
        }
    }

    /// Whether the iPhone takes touches, now or soon. An iPhone that was carried away loses the
    /// picture and Bluetooth together, and needs a moment when it is back.
    async fn is_in_reach(&self) -> bool {
        if self.input.is_connected() == Some(true) {
            return true;
        }
        info!("The iPhone is out of Bluetooth reach, waiting for it");
        let is_back = self.arrives().await;
        if !is_back {
            info!("Mirroring was not started: the iPhone did not come back");
        }
        is_back
    }

    async fn arrives(&self) -> bool {
        let connects = async {
            while self.input.is_connected() != Some(true) {
                sleep(pause(500)).await;
            }
        };
        let is_there = timeout(ARRIVING, connects).await.is_ok();
        if is_there {
            sleep(SETTLING).await;
        }
        is_there
    }

    async fn pause_music(&self) {
        match self.input.pause_media().await {
            Ok(true) => info!("Paused the iPhone's music, because it stopped mirroring"),
            Ok(false) => info!("The iPhone's music was not paused: no Bluetooth control"),
            Err(e) => warn!("The iPhone's music was not paused: {e}"),
        }
    }

    /// Chooses this PC in Control Center, without seeing the iPhone. `true` if a picture came.
    async fn bring_back(&self, spots: [Spot; 2]) -> bool {
        if self.is_live() {
            return false;
        }
        let trust = self.input.phone_id().map(|id| self.known.expect(&id));
        if trust != Some(PhoneTrust::Known) {
            info!("Mirroring was not started: Bluetooth phone {trust:?}");
            return false;
        }
        info!("Starting the mirroring through Control Center");
        let is_back = match self.choose_this_pc(spots).await {
            Ok(is_back) => is_back,
            Err(e) => {
                warn!("Mirroring was not started: {e}");
                false
            }
        };
        info!("The picture came: {is_back}");
        is_back
    }

    async fn choose_this_pc(&self, [button, this_pc]: [Spot; 2]) -> mirra_core::Result<bool> {
        // From what the iPhone shows now. An app that lies on its side or keeps the swipe for itself
        // is left for the Home Screen, where everything is where it was learned.
        if !self.open_list(button).await? {
            self.input.press_button(HardwareButton::Home).await?;
            sleep(GOING_HOME).await;
            if !self.open_list(button).await? {
                self.input.press_button(HardwareButton::Home).await?;
                return Ok(false);
            }
        }
        // The user may have been faster; a touch would now hit something else.
        if self.is_live() {
            self.input.press_button(HardwareButton::Home).await?;
            return Ok(true);
        }
        control_center::touch(&*self.input, this_pc).await?;
        let mut status = self.status.clone();
        let live = status.wait_for(|s| s.link == AirPlayLink::Live);
        let came = matches!(timeout(CONNECTING, live).await, Ok(Ok(_)));
        if !came {
            if let Some(id) = self.input.phone_id() {
                self.known.missed(&id);
            }
        }
        self.close_list().await?;
        Ok(came)
    }

    /// Leaves the list of receivers, then Control Center, for what the iPhone showed before. The
    /// Home button would close only the list, and pressed again might leave the user's app.
    async fn close_list(&self) -> mirra_core::Result<()> {
        for _ in 0..2 {
            sleep(CLOSING).await;
            control_center::touch(&*self.input, control_center::OUTSIDE).await?;
        }
        Ok(())
    }

    /// Opens the list of receivers in Control Center. `false` if the iPhone did not look for them.
    async fn open_list(&self, button: Spot) -> mirra_core::Result<bool> {
        control_center::open(&*self.input).await?;
        sleep(OPENING).await;
        if self.is_live() {
            return Ok(true);
        }
        let mut lookups = self.lookups.clone();
        lookups.mark_unchanged();
        // Control Center sometimes ignores the first touch.
        for touch in 1..=2 {
            control_center::touch(&*self.input, button).await?;
            if matches!(timeout(LOOKING_UP, lookups.changed()).await, Ok(Ok(()))) {
                info!("The iPhone opened its list of receivers at touch {touch}");
                sleep(LISTING).await;
                return Ok(true);
            }
        }
        info!("The iPhone did not open its list of receivers");
        Ok(false)
    }

    fn is_live(&self) -> bool {
        self.status.borrow().link == AirPlayLink::Live
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use mirra_core::{Point, Result, ScreenSize};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// An iPhone that starts mirroring when touched at `this_pc`.
    struct Phone {
        status: watch::Sender<AirPlayStatus>,
        lookups: watch::Sender<Option<Instant>>,
        done: Mutex<Vec<String>>,
        connected: AtomicBool,
        /// How many touches on Screen Mirroring it ignores.
        ignores: AtomicUsize,
        answers: bool,
    }

    impl Phone {
        fn new(connected: bool, ignores: usize, answers: bool) -> Arc<Self> {
            Arc::new(Self {
                status: watch::Sender::new(AirPlayStatus {
                    phone: Some("airplay".into()),
                    ..Default::default()
                }),
                lookups: watch::Sender::default(),
                done: Mutex::default(),
                connected: AtomicBool::new(connected),
                ignores: AtomicUsize::new(ignores),
                answers,
            })
        }

        fn note(&self, what: String) {
            self.done.lock().unwrap().push(what);
        }

        fn set(&self, link: AirPlayLink) {
            self.status.send_modify(|s| s.link = link);
        }
    }

    #[async_trait]
    impl InputBackend for Phone {
        fn backend_name(&self) -> &'static str {
            "test"
        }
        fn phone_id(&self) -> Option<String> {
            self.connected
                .load(Ordering::Relaxed)
                .then(|| "bluetooth".into())
        }
        fn is_connected(&self) -> Option<bool> {
            Some(self.connected.load(Ordering::Relaxed))
        }
        async fn connect(&self) -> Result<()> {
            Ok(())
        }
        async fn health_check(&self) -> Result<bool> {
            Ok(true)
        }
        async fn screen_size(&self) -> Result<ScreenSize> {
            Ok(ScreenSize::new(400, 800))
        }
        async fn tap(&self, p: Point) -> Result<()> {
            self.note(format!("tap {} {}", p.x, p.y));
            if p == Point::new(100.0, 200.0) {
                if self.ignores.load(Ordering::Relaxed) > 0 {
                    self.ignores.fetch_sub(1, Ordering::Relaxed);
                    return Ok(());
                }
                self.lookups
                    .send_replace(Instant::now().checked_sub(CHOOSING));
            }
            if self.answers && p == Point::new(200.0, 400.0) {
                self.set(AirPlayLink::Live);
            }
            Ok(())
        }
        async fn drag(&self, _: Point, _: Point, _: u64) -> Result<()> {
            self.note("drag".into());
            Ok(())
        }
        async fn pinch(&self, _: Point, _: f64, _: f64) -> Result<()> {
            Ok(())
        }
        async fn type_text(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn press_button(&self, button: HardwareButton) -> Result<()> {
            self.note(format!("{button:?}"));
            Ok(())
        }
        async fn pause_media(&self) -> Result<bool> {
            self.note("pause".into());
            Ok(true)
        }
        async fn get_clipboard(&self) -> Result<String> {
            Ok(String::new())
        }
        async fn set_clipboard(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    const BROUGHT_BACK: [&str; 6] = [
        "pause",
        "drag",
        "tap 100 200",
        "tap 200 400",
        "tap 200 720",
        "tap 200 720",
    ];

    /// The iPhone was connected before, unless `is_known` is false.
    fn known_phones(is_known: bool) -> Arc<KnownPhones> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "mirra-drop-{}-{}.json",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let known = Arc::new(KnownPhones::at(std::env::temp_dir().join(name)));
        known.forget_all();
        if is_known {
            known.meet("airplay", "bluetooth");
        }
        known
    }

    struct Test {
        known: Arc<KnownPhones>,
        phone: Arc<Phone>,
        wish: Arc<Notify>,
    }

    impl Test {
        /// An iPhone that is there, but not taken when Mirra starts.
        async fn start(answers: bool, automatic: bool) -> Self {
            let phone = Phone::new(true, 0, answers);
            phone.set(AirPlayLink::Live);
            let test = Self::with(phone, automatic, true);
            test.done().await;
            test
        }

        fn with(phone: Arc<Phone>, automatic: bool, is_known: bool) -> Self {
            let known = known_phones(is_known);
            let wish = Arc::new(Notify::new());
            let after = AfterDrop {
                status: phone.status.subscribe(),
                lookups: phone.lookups.subscribe(),
                known: known.clone(),
                input: phone.clone(),
                wish: wish.clone(),
            };
            tokio::spawn(after.follow(move || MirraConfig {
                reconnect_automatically: automatic,
                screen_mirroring_spots: Some([(0.25, 0.25), (0.5, 0.5)]),
                ..Default::default()
            }));
            Self { known, phone, wish }
        }

        /// What Mirra did on the iPhone since the last call, once it has stopped doing things.
        async fn done(&self) -> Vec<String> {
            let count = || self.phone.done.lock().unwrap().len();
            loop {
                let before = count();
                sleep(Duration::from_millis(500)).await;
                if count() == before {
                    break;
                }
            }
            std::mem::take(&mut *self.phone.done.lock().unwrap())
        }

        async fn drop_picture(&self) -> Vec<String> {
            self.phone.set(AirPlayLink::Live);
            self.done().await;
            self.phone.set(AirPlayLink::Lost);
            self.done().await
        }
    }

    #[tokio::test]
    async fn brings_the_picture_back_once() {
        let test = Test::start(true, true).await;
        assert_eq!(test.drop_picture().await, BROUGHT_BACK);
        // Ended again at once: the user does not want it.
        test.phone.set(AirPlayLink::Lost);
        assert_eq!(test.done().await, ["pause"]);
        test.wish.notify_one();
        assert_eq!(test.done().await, BROUGHT_BACK[1..]);
    }

    #[tokio::test]
    async fn does_not_repeat_what_fails() {
        let test = Test::start(false, true).await;
        assert_eq!(test.drop_picture().await, BROUGHT_BACK);
        assert!(test.done().await.is_empty());
        // It may have chosen another device: the user has to connect by hand once.
        assert_eq!(test.known.expect("bluetooth"), PhoneTrust::Missed);
        test.wish.notify_one();
        assert!(test.done().await.is_empty());
    }

    #[tokio::test]
    async fn starts_once_the_iphone_is_there() {
        let test = Test::with(Phone::new(false, 0, true), true, true);
        assert!(test.done().await.is_empty());
        test.phone.connected.store(true, Ordering::Relaxed);
        assert_eq!(test.done().await, BROUGHT_BACK[1..]);
        assert!(test.done().await.is_empty());
    }

    #[tokio::test]
    async fn waits_for_an_iphone_that_was_carried_away() {
        let test = Test::start(true, false).await;
        test.phone.connected.store(false, Ordering::Relaxed);
        assert!(test.drop_picture().await.is_empty());
        test.wish.notify_one();
        assert!(test.done().await.is_empty());
        test.phone.connected.store(true, Ordering::Relaxed);
        assert_eq!(test.done().await, BROUGHT_BACK[1..]);
    }

    #[tokio::test]
    async fn touches_again_when_the_first_touch_was_ignored() {
        let test = Test::with(Phone::new(true, 1, true), true, true);
        assert_eq!(
            test.done().await,
            [&["drag", "tap 100 200"], &BROUGHT_BACK[2..]].concat()
        );
    }

    #[tokio::test]
    async fn does_not_choose_from_a_list_that_did_not_open() {
        let test = Test::with(Phone::new(true, usize::MAX, true), true, true);
        let mut done = test.done().await;
        done.extend(test.done().await);
        // Tries once more from the Home Screen.
        let tries = ["drag", "tap 100 200", "tap 100 200", "Home"];
        assert_eq!(done, [tries, tries].concat());
    }

    #[tokio::test]
    async fn does_not_touch_an_iphone_that_never_connected() {
        let test = Test::with(Phone::new(true, 0, true), true, false);
        test.wish.notify_one();
        assert!(test.done().await.is_empty());
    }

    #[tokio::test]
    async fn leaves_the_music_of_another_iphone_alone() {
        let test = Test::start(true, true).await;
        test.phone
            .status
            .send_modify(|s| s.phone = Some("stranger".into()));
        assert!(test.drop_picture().await.is_empty());
    }

    #[tokio::test]
    async fn accepts_that_the_user_stopped_it() {
        let test = Test::start(true, true).await;
        test.phone.lookups.send_replace(Some(Instant::now()));
        assert_eq!(test.drop_picture().await, ["pause"]);
    }

    #[tokio::test]
    async fn leaves_a_dark_iphone_alone() {
        let test = Test::start(true, true).await;
        test.phone.status.send_modify(|s| {
            s.link = AirPlayLink::Live;
            s.screen_off = true;
        });
        test.done().await;
        test.phone.status.send_modify(|s| {
            s.link = AirPlayLink::Lost;
            s.screen_off = false;
        });
        assert_eq!(test.done().await, ["pause"]);
    }

    #[tokio::test]
    async fn uses_a_learned_spot_from_the_next_connection_on() {
        let phone = Phone::new(true, 0, true);
        phone.set(AirPlayLink::Live);
        let learned = Arc::new(AtomicBool::new(false));
        let after = AfterDrop {
            status: phone.status.subscribe(),
            lookups: phone.lookups.subscribe(),
            known: known_phones(true),
            input: phone.clone(),
            wish: Arc::default(),
        };
        let is_learned = learned.clone();
        tokio::spawn(after.follow(move || {
            MirraConfig {
                reconnect_automatically: true,
                screen_mirroring_spots: is_learned
                    .load(Ordering::Relaxed)
                    .then_some([(0.25, 0.25), (0.5, 0.5)]),
                ..Default::default()
            }
        }));
        sleep(Duration::from_millis(200)).await;
        learned.store(true, Ordering::Relaxed);
        phone.set(AirPlayLink::Live);
        sleep(Duration::from_millis(200)).await;
        phone.set(AirPlayLink::Lost);
        sleep(Duration::from_millis(500)).await;
        assert_eq!(*phone.done.lock().unwrap(), ["pause"]);
    }

    #[tokio::test]
    async fn only_pauses_when_not_automatic() {
        let test = Test::start(true, false).await;
        assert_eq!(test.drop_picture().await, ["pause"]);
    }

    #[tokio::test]
    async fn does_nothing_when_closed_here() {
        let phone = Phone::new(true, 0, true);
        phone.set(AirPlayLink::Live);
        let shutdown = watch::Sender::new(false);
        let after = AfterDrop {
            status: phone.status.subscribe(),
            lookups: phone.lookups.subscribe(),
            known: known_phones(true),
            input: phone.clone(),
            wish: Arc::default(),
        };
        let task = tokio::spawn(after.run(shutdown.subscribe()));
        sleep(Duration::from_millis(50)).await;
        shutdown.send_replace(true);
        phone.set(AirPlayLink::Lost);
        task.await.unwrap();
        assert!(phone.done.lock().unwrap().is_empty());
    }
}
