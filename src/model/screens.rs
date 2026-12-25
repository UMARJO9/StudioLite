//! The "Screens" tab: which screens of the application were opened, and what each of them cost
//! in requests, frames and Compose functions run.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::Model;
use super::network::Exchange;
use super::viewer::Tab;
use crate::backend::android::DeviceState;
use crate::backend::screens::{self, Event, Helper, Session};
use crate::text::screens::{Area, Function, Place, Tick, Tracker};
use crate::text::time;

/// Older visits are forgotten first.
const MAX_VISITS: usize = 500;
/// A new screen is given this long to draw itself before its picture is taken.
const SETTLE: Duration = Duration::from_millis(450);
/// The picture of the screen in front is taken anew this often.
const REFRESH: Duration = Duration::from_millis(2000);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
}

/// One stay on a screen.
pub struct Visit {
    pub id: u64,
    pub place: Place,
    /// Milliseconds since 1970 by this computer's clock, as for the requests.
    pub started: i64,
    pub ended: Option<i64>,
    pub frames: u32,
    /// Frames that took the time of more than one.
    pub slow: u32,
    pub frozen: u32,
    /// How many times each Compose function has run.
    pub composed: HashMap<String, u64>,
    /// Runs of the application's own functions.
    pub runs: u64,
    pub image: Option<Arc<RgbaImage>>,
    /// The size of the device's screen and where the functions were on it, as last reported.
    pub outline: Option<((u32, u32), Vec<Area>)>,
    /// Started by the user's mark, not by a move in the application.
    pub marked: bool,
}

impl Visit {
    /// Until the end or, if there is none yet, until `now`.
    pub fn duration_ms(&self, now: i64) -> i64 {
        (self.ended.unwrap_or(now) - self.started).max(0)
    }

    /// Whether a request began on this screen.
    fn holds(&self, exchange: &Exchange, now: i64) -> bool {
        exchange.time >= self.started && exchange.time < self.ended.unwrap_or(now + 1)
    }

    /// The functions that ran most, with their counts. Those of libraries only if asked for.
    pub fn top(&self, libraries: bool) -> Vec<(&str, u64)> {
        let wanted = |(info, _): &(&String, &u64)| libraries || Function::new(info).is_own();
        let functions = self.composed.iter().filter(wanted);
        let mut list: Vec<(&str, u64)> = functions
            .map(|(info, count)| (info.as_str(), *count))
            .collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        list
    }
}

#[derive(Default)]
pub struct Screens {
    pub open: bool,
    pub state: State,
    /// Name of the device being watched.
    pub device: String,
    /// The application that reports, once it has connected.
    pub app: Option<String>,
    /// Whether it uses Compose, and so can tell which functions run.
    pub compose: bool,
    /// The oldest first.
    pub visits: Vec<Visit>,
    pub selected: Option<u64>,
    /// Whether debug builds of the project have the helper. None until it is known.
    pub helper: Option<Helper>,
    pub installing: bool,
    session: Option<Session>,
    serial: String,
    tracker: Tracker,
    next_id: u64,
    /// A picture is being taken.
    shooting: bool,
    shot_at: Option<Instant>,
    /// Tells apart the measurements started one after another.
    run: u64,
}

impl Screens {
    pub fn get(&self, id: u64) -> Option<&Visit> {
        self.visits.iter().find(|visit| visit.id == id)
    }

    fn end_last(&mut self, now: i64) {
        if let Some(last) = self.visits.last_mut().filter(|visit| visit.ended.is_none()) {
            last.ended = Some(now);
        }
    }

    fn begin(&mut self, place: Place, now: i64, marked: bool) -> u64 {
        self.end_last(now);
        self.next_id += 1;
        self.visits.push(Visit {
            id: self.next_id,
            place,
            started: now,
            ended: None,
            frames: 0,
            slow: 0,
            frozen: 0,
            composed: HashMap::new(),
            runs: 0,
            image: None,
            outline: None,
            marked,
        });
        if self.visits.len() > MAX_VISITS {
            let old = self.visits.remove(0);
            if self.selected == Some(old.id) {
                self.selected = None;
            }
        }
        self.next_id
    }

    /// Returns the visit whose picture is to be taken: one that has just begun, or the one in
    /// front if the places of its functions have just been told.
    fn receive(&mut self, tick: Tick, now: i64) -> Option<u64> {
        let place = self.tracker.place(&tick);
        let current = self.visits.last().filter(|visit| visit.ended.is_none());
        let moved = current.is_none_or(|visit| visit.place != place);
        let begun = moved.then(|| self.begin(place, now, false));
        let visit = self.visits.last_mut()?;
        visit.frames += tick.frames;
        visit.slow += tick.slow;
        visit.frozen += tick.frozen;
        for (info, count) in tick.composed {
            if Function::new(&info).is_own() {
                visit.runs += u64::from(count);
            }
            *visit.composed.entry(info).or_default() += u64::from(count);
        }
        let outlined = tick.screen.is_some();
        if let Some(screen) = tick.screen {
            visit.outline = Some((screen, tick.boxes));
        }
        // The picture has to be of the same moment as the places.
        begun.or(outlined.then_some(visit.id))
    }

    pub fn clear(&mut self) {
        self.visits.clear();
        self.selected = None;
    }
}

/// What the requests of a screen add up to.
#[derive(Default)]
pub struct Requests<'a> {
    pub list: Vec<&'a Exchange>,
    pub failed: usize,
    pub bytes: u64,
    pub slowest: Option<&'a Exchange>,
}

impl Model {
    pub fn open_screens(&mut self) {
        self.screens.open = true;
        self.viewer.active = Tab::Screens;
        self.check_helper();
    }

    /// The device would go on sending reports unseen, so closing also stops.
    pub fn close_screens(&mut self) {
        self.screens.open = false;
        self.stop_screens();
    }

    /// Why measuring cannot start, or None if it can.
    pub fn screens_blocked(&self) -> Option<&'static str> {
        match self.devices.selected().map(|device| device.state) {
            None => Some(tr!("Выберите устройство", "Choose a device")),
            Some(DeviceState::Stopped) => Some(tr!(
                "Сначала запустите эмулятор",
                "Start the emulator first"
            )),
            Some(DeviceState::Unauthorized) => Some(tr!(
                "Подтвердите отладку по USB на устройстве",
                "Allow USB debugging on the device"
            )),
            Some(DeviceState::Offline) => {
                Some(tr!("Устройство не в сети", "The device is offline"))
            }
            Some(DeviceState::Online) => None,
        }
    }

    pub fn start_screens(&mut self) {
        if self.screens.state != State::Off {
            return;
        }
        if let Some(reason) = self.screens_blocked() {
            return self.toasts.warning(reason.to_string());
        }
        let Some(device) = self.devices.selected() else {
            return;
        };
        let Some(serial) = device.serial.clone() else {
            return;
        };
        let screens = &mut self.screens;
        screens.device = device.name.clone();
        screens.serial = serial.clone();
        screens.state = State::Starting;
        screens.app = None;
        screens.tracker = Tracker::default();
        screens.run += 1;
        let run = screens.run;
        let events = self.jobs.channel(move |model, event| {
            if model.screens.run == run {
                model.screen_event(event);
            }
        });
        let work = screens::start(self.sdk_project(), serial, events);
        self.jobs.spawn(work, move |model, result| {
            let screens = &mut model.screens;
            match result {
                // Stopped or started anew meanwhile.
                Ok(session) if screens.run != run || screens.state != State::Starting => {
                    model.jobs.spawn(session.stop(), |_, ()| {});
                }
                Ok(session) => {
                    screens.session = Some(session);
                    screens.state = State::On;
                }
                Err(e) => {
                    if screens.run == run {
                        screens.state = State::Off;
                    }
                    model.toasts.error(tr!("Экраны", "Screens"), e);
                }
            }
        });
    }

    pub fn stop_screens(&mut self) {
        let screens = &mut self.screens;
        screens.state = State::Off;
        screens.app = None;
        screens.run += 1;
        screens.end_last(time::now_ms());
        if let Some(session) = screens.session.take() {
            self.jobs.spawn(session.stop(), |_, ()| {});
        }
    }

    fn screen_event(&mut self, event: Event) {
        let now = time::now_ms();
        match event {
            Event::Connected { package, compose } => {
                self.screens.app = Some(package);
                self.screens.compose = compose;
                self.screens.tracker = Tracker::default();
            }
            Event::Disconnected => {
                self.screens.app = None;
                self.screens.end_last(now);
            }
            Event::Tick(tick) => {
                let visits = self.screens.visits.len();
                if let Some(id) = self.screens.receive(tick, now) {
                    // A new screen is given time to draw itself.
                    let new = self.screens.visits.len() != visits;
                    self.take_picture(id, if new { SETTLE } else { Duration::ZERO });
                }
            }
        }
    }

    /// Ends the stay on the screen and begins another on the same one, to measure a part of it.
    pub fn mark_screen(&mut self) {
        let screens = &mut self.screens;
        let Some(last) = screens.visits.last().filter(|visit| visit.ended.is_none()) else {
            return;
        };
        let place = last.place.clone();
        let id = screens.begin(place, time::now_ms(), true);
        self.take_picture(id, Duration::ZERO);
    }

    /// Takes a picture of the device's screen for this visit, if it is still the one in front.
    fn take_picture(&mut self, id: u64, after: Duration) {
        let screens = &mut self.screens;
        if screens.shooting || screens.state != State::On {
            return;
        }
        screens.shooting = true;
        let (project, serial) = (self.sdk_project(), self.screens.serial.clone());
        let work = async move {
            tokio::time::sleep(after).await;
            screens::screenshot(project, serial).await
        };
        self.jobs.spawn(work, move |model, result| {
            let screens = &mut model.screens;
            screens.shooting = false;
            screens.shot_at = Some(Instant::now());
            let last = screens.visits.last().map(|visit| visit.id);
            let current = screens
                .visits
                .last_mut()
                .filter(|visit| visit.ended.is_none());
            match (result, current) {
                (Ok(image), Some(visit)) if visit.id == id => visit.image = Some(Arc::new(image)),
                // The screen has changed while its picture was being taken.
                (Ok(_), Some(_)) => {
                    if let Some(id) = last {
                        model.take_picture(id, Duration::ZERO);
                    }
                }
                // A device that gives no pictures is no reason to stop measuring.
                _ => {}
            }
        });
    }

    /// Keeps the picture of the screen in front fresh. Called while the tab is looked at.
    pub fn refresh_picture(&mut self) {
        let screens = &self.screens;
        let due = screens.shot_at.is_none_or(|at| at.elapsed() >= REFRESH);
        let current = screens.visits.last().filter(|visit| visit.ended.is_none());
        if let (true, Some(visit)) = (due && screens.app.is_some(), current) {
            let id = visit.id;
            self.take_picture(id, Duration::ZERO);
        }
    }

    /// The requests that began while this screen was open, the earliest first.
    pub fn requests_of(&self, visit: &Visit) -> Requests<'_> {
        let now = time::now_ms();
        let exchanges = self.network.exchanges.iter();
        let list: Vec<&Exchange> = exchanges
            .filter(|exchange| !exchange.is_opaque() && visit.holds(exchange, now))
            .collect();
        Requests {
            failed: list.iter().filter(|exchange| exchange.is_failed()).count(),
            bytes: list.iter().map(|e| e.request.size + e.response.size).sum(),
            slowest: list
                .iter()
                .copied()
                .max_by_key(|exchange| exchange.duration()),
            list,
        }
    }

    /// Looks whether debug builds of the project report their screens.
    pub(super) fn check_helper(&mut self) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        if !self.screens.open {
            return;
        }
        let work = screens::check(project.clone(), self.build_config().folder);
        self.jobs.spawn(work, move |model, result| {
            if model.project.path() == Some(&project) {
                let helper = result.unwrap_or_else(|e| Helper::Impossible(e.to_string()));
                model.screens.helper = Some(helper);
            }
        });
    }

    /// Adds the helper to debug builds. The user has agreed to it.
    pub fn install_helper(&mut self) {
        let Some(project) = self.project.path().map(String::from) else {
            return;
        };
        self.screens.installing = true;
        let work = screens::install(project, self.build_config().folder);
        self.jobs.spawn(work, |model, result| {
            model.screens.installing = false;
            match result {
                Ok(()) => model.toasts.success(tr!(
                    "Помощник добавлен. Запустите приложение через Run",
                    "The helper is added. Start the app with Run"
                )),
                Err(e) => model.toasts.error(tr!("Экраны", "Screens"), e),
            }
            model.check_helper();
            model.refresh_tree();
            model.refresh_git_status();
        });
    }

    /// Another project has other screens.
    pub(super) fn reset_screens(&mut self) {
        let open = self.screens.open;
        self.stop_screens();
        self.screens.clear();
        self.screens.helper = None;
        if open {
            self.check_helper();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::network::proxy::Event as Seen;
    use crate::model::testing::TestModel;

    fn tick(time: i64, frames: u32, slow: u32, composed: &[(&str, u32)]) -> Tick {
        Tick {
            time,
            activity: "com.shop.MainActivity".into(),
            windows: vec!["w".into()],
            frames,
            slow,
            composed: composed
                .iter()
                .map(|(name, count)| (name.to_string(), *count))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn each_screen_gets_what_happened_on_it() {
        let mut m = TestModel::new("screens");
        let home = "com.shop.HomeScreen (Home.kt:1)";
        let card = "com.shop.Card (Card.kt:1)";
        let text = "androidx.compose.material3.Text (Text.kt:1)";
        let screens = &mut m.screens;
        assert!(
            screens
                .receive(tick(0, 30, 1, &[(home, 1), (card, 4), (text, 9)]), 1000)
                .is_some()
        );
        assert!(
            screens
                .receive(tick(500, 30, 2, &[(card, 6)]), 1500)
                .is_none()
        );
        let cart = "com.shop.CartScreen (Cart.kt:1)";
        assert!(
            screens
                .receive(tick(1000, 20, 0, &[(cart, 1)]), 2000)
                .is_some()
        );

        let titles: Vec<String> = screens.visits.iter().map(|v| v.place.title()).collect();
        assert_eq!(titles, ["HomeScreen", "CartScreen"]);
        let first = &screens.visits[0];
        assert_eq!((first.started, first.ended), (1000, Some(2000)));
        assert_eq!((first.frames, first.slow, first.runs), (60, 3, 11));
        assert_eq!(first.top(false), [(card, 10), (home, 1)]);
        assert_eq!(first.top(true)[0], (card, 10));
        assert_eq!(first.top(true).len(), 3);

        // Requests belong to the screen on which they began.
        for (id, started) in [(1, 1200), (2, 1900), (3, 2500)] {
            let at = Instant::now();
            m.network.receive(
                0,
                Seen::Started {
                    id,
                    at,
                    method: "GET".into(),
                    scheme: "https",
                    host: "shop.com".into(),
                    path: format!("/{id}"),
                    headers: Vec::new(),
                },
            );
            let exchange = m.network.exchanges.back_mut().unwrap();
            exchange.time = started;
            exchange.status = Some(if id == 2 { 500 } else { 200 });
        }
        let requests = m.requests_of(&m.screens.visits[0]);
        let paths: Vec<&str> = requests.list.iter().map(|e| e.path.as_str()).collect();
        assert_eq!((paths, requests.failed), (vec!["/1", "/2"], 1));
        assert_eq!(m.requests_of(&m.screens.visits[1]).list.len(), 1);

        // A mark begins another stay on the same screen.
        m.screens.state = State::On;
        m.mark_screen();
        let last = m.screens.visits.last().unwrap();
        assert!(last.marked && last.place.title() == "CartScreen");
        assert_eq!(m.screens.visits.len(), 3);
        m.stop_screens();
        assert!(m.screens.visits.iter().all(|visit| visit.ended.is_some()));
    }
}
