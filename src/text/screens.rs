//! What the helper inside the application reports, and which screen that means.
//!
//! The helper names the activity, the fragments, the windows and the Compose functions that
//! have run. A screen made with Compose is told by the names of its functions: `CartScreen`,
//! `ProfileRoute`, `FiltersSheet`.

use std::collections::HashMap;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum Message {
    #[serde(rename_all = "camelCase")]
    Hello {
        package: String,
        #[serde(default)]
        compose: bool,
        #[serde(default)]
        version: u32,
    },
    Tick(Tick),
}

/// Half a second of the application's life.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Tick {
    /// Milliseconds since 1970, by the device's clock.
    pub time: i64,
    pub activity: String,
    /// Shown fragments, the outer ones first.
    pub fragments: Vec<String>,
    /// Titles of the application's windows, the lowest first.
    pub windows: Vec<String>,
    pub frames: u32,
    /// Frames that took the time of more than one.
    pub slow: u32,
    pub frozen: u32,
    /// Compose functions that have run, and how many times, in the order of their first runs.
    pub composed: Vec<(String, u32)>,
    /// The size of the device's screen, if this report tells where the functions are.
    pub screen: Option<(u32, u32)>,
    pub boxes: Vec<Area>,
}

/// Where a Compose function of the application is on the screen: its name, its file and its
/// left, top, right and bottom in the device's pixels.
pub type Area = (String, String, i32, i32, i32, i32);

/// The runs of each function by its name and file, which is how its places are told.
pub fn runs_by_place<'a>(
    composed: impl Iterator<Item = (&'a String, &'a u64)>,
) -> HashMap<(&'a str, &'a str), u64> {
    let mut runs = HashMap::new();
    for (info, count) in composed {
        let function = Function::new(info);
        let file = function
            .place
            .rsplit_once(':')
            .map_or(function.place, |(file, _)| file);
        *runs.entry((function.name, file)).or_default() += count;
    }
    runs
}

pub fn parse(line: &str) -> Option<Message> {
    serde_json::from_str(line.trim()).ok()
}

/// A Compose function as it is reported: `com.shop.ui.CartScreen (CartScreen.kt:42)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Function<'a> {
    /// `CartScreen`
    pub name: &'a str,
    /// `com.shop.ui`
    pub package: &'a str,
    /// `CartScreen.kt:42`
    pub place: &'a str,
}

impl<'a> Function<'a> {
    pub fn new(info: &'a str) -> Self {
        let (full, place) = info.split_once(" (").unwrap_or((info, ""));
        let (package, name) = full.rsplit_once('.').unwrap_or(("", full));
        Self {
            name,
            package,
            place: place.trim_end_matches(')'),
        }
    }

    /// Written by the developers of the application, not taken from a library.
    pub fn is_own(&self) -> bool {
        let libraries = [
            "androidx.",
            "android.",
            "kotlin.",
            "kotlinx.",
            "com.google.",
        ];
        !libraries
            .iter()
            .any(|library| self.package.starts_with(library))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Screen,
    /// A sheet or a dialog over a screen.
    Overlay,
}

fn role(name: &str) -> Option<Role> {
    let ends = |ends: &[&str]| ends.iter().any(|end| name.ends_with(end) && name != *end);
    if ends(&["Sheet", "Dialog", "Modal", "Popup"]) {
        Some(Role::Overlay)
    } else if ends(&["Screen", "Route", "Page", "Destination", "Pane"]) {
        Some(Role::Screen)
    } else {
        None
    }
}

/// `CartFragment` of `com.shop.cart.CartFragment`, `Inner` of `com.shop.Outer$Inner`.
pub fn simple(class: &str) -> &str {
    class.rsplit(['.', '$']).next().unwrap_or(class)
}

/// Where the user is in the application.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Place {
    pub screen: String,
    /// A sheet or a dialog over it.
    pub overlay: Option<String>,
    pub activity: String,
}

impl Place {
    pub fn title(&self) -> String {
        match &self.overlay {
            Some(overlay) => format!("{} › {overlay}", self.screen),
            None => self.screen.clone(),
        }
    }
}

/// A function is taken as newly shown if it has not run for this long.
const AWAY_MS: i64 = 1500;

/// Follows the reports and tells the place.
#[derive(Default)]
pub struct Tracker {
    activity: String,
    /// The Compose function that is the screen.
    screen: Option<String>,
    /// The sheet or dialog, and the most windows there were while it was open.
    overlay: Option<(String, usize)>,
    /// When the functions that may be screens ran last.
    seen: HashMap<String, i64>,
}

impl Tracker {
    pub fn place(&mut self, tick: &Tick) -> Place {
        if tick.activity != self.activity {
            *self = Self {
                activity: tick.activity.clone(),
                ..Self::default()
            };
        }
        let (mut screen, mut overlay, mut library) = (None, None, None);
        for (info, _) in &tick.composed {
            let function = Function::new(info);
            let Some(role) = role(function.name) else {
                continue;
            };
            let last = self.seen.insert(info.clone(), tick.time);
            let new = last.is_none_or(|last| tick.time - last > AWAY_MS);
            match (role, new, function.is_own()) {
                // The innermost one is the screen: the outer ones only hold the navigation.
                (Role::Screen, true, true) => screen = Some(function.name),
                // The outermost one has the name the developers gave it.
                (Role::Overlay, true, true) if overlay.is_none() => overlay = Some(function.name),
                (Role::Overlay, true, false) if library.is_none() => library = Some(function.name),
                _ => {}
            }
        }
        let windows = self.count(tick);
        if let Some(screen) = screen {
            self.screen = Some(screen.to_string());
            self.overlay = None;
        }
        if let Some(overlay) = overlay.or(library) {
            self.overlay = Some((overlay.to_string(), windows));
        }
        // A sheet is a window of its own: once there are fewer of them, it is gone.
        if let Some((_, most)) = &mut self.overlay {
            *most = (*most).max(windows);
            if windows < *most {
                self.overlay = None;
            }
        }

        let shown: Vec<&str> = tick.fragments.iter().map(|class| simple(class)).collect();
        let is_overlay = |name: &&&str| role(name) == Some(Role::Overlay);
        let fragment = shown.iter().rfind(|name| !is_overlay(name)).copied();
        let fragment_over = shown.iter().rfind(is_overlay).copied();
        let activity = simple(&tick.activity);
        let compose_over = self.overlay.as_ref().map(|overlay| overlay.0.as_str());
        let named = compose_over.or(fragment_over).map(String::from);
        Place {
            screen: self
                .screen
                .as_deref()
                .or(fragment)
                .unwrap_or(activity)
                .to_string(),
            overlay: named.or_else(|| (windows > 1).then(|| tr!("диалог", "dialog").to_string())),
            activity: activity.to_string(),
        }
    }

    /// Windows that cover the screen. Menus, hints and toasts come and go too often to count.
    fn count(&self, tick: &Tick) -> usize {
        let passing = |title: &&String| title.starts_with("PopupWindow") || *title == "Toast";
        tick.windows.iter().filter(|title| !passing(title)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(time: i64, windows: usize, fragments: &[&str], composed: &[&str]) -> Tick {
        Tick {
            time,
            activity: "com.shop.MainActivity".into(),
            fragments: fragments.iter().map(|name| name.to_string()).collect(),
            windows: vec!["com.shop/com.shop.MainActivity".to_string(); windows],
            composed: composed.iter().map(|name| (name.to_string(), 1)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn reads_reports() {
        let hello = r#"{"t":"hello","version":1,"package":"com.shop","pid":7,"compose":true}"#;
        let expected = Message::Hello {
            package: "com.shop".into(),
            compose: true,
            version: 1,
        };
        assert_eq!(parse(hello), Some(expected));
        let report = r#"{"t":"tick","time":5,"activity":"a.B","fragments":["a.C"],"windows":[],
            "frames":30,"slow":2,"frozen":0,"frameMs":16.6,"composed":[["a.Cart (Cart.kt:4)",3]]}"#;
        let Some(Message::Tick(tick)) = parse(&report.replace('\n', "")) else {
            panic!()
        };
        assert_eq!(
            (tick.frames, tick.slow, &tick.fragments[0]),
            (30, 2, &"a.C".to_string())
        );
        assert_eq!(tick.composed, [("a.Cart (Cart.kt:4)".to_string(), 3)]);
        assert_eq!((tick.screen, tick.boxes.len()), (None, 0));
        let places =
            r#"{"t":"tick","screen":[1080,2400],"boxes":[["Cart","Cart.kt",0,10,1080,300]]}"#;
        let Some(Message::Tick(tick)) = parse(places) else {
            panic!()
        };
        assert_eq!(tick.screen, Some((1080, 2400)));
        assert_eq!(
            tick.boxes[0],
            ("Cart".into(), "Cart.kt".into(), 0, 10, 1080, 300)
        );
        let composed = [
            ("a.Cart (Cart.kt:4)".to_string(), 3),
            ("a.Cart (Cart.kt:9)".to_string(), 2),
        ];
        let runs = runs_by_place(composed.iter().map(|(info, count)| (info, count)));
        assert_eq!(runs.get(&("Cart", "Cart.kt")), Some(&5));
        assert_eq!(parse("{\"t\":\"other\"}"), None);

        let function = Function::new("com.shop.ui.CartScreen (CartScreen.kt:42)");
        assert_eq!(
            (function.name, function.package, function.place),
            ("CartScreen", "com.shop.ui", "CartScreen.kt:42")
        );
        assert!(function.is_own());
        assert!(!Function::new("androidx.compose.material3.Text (Text.kt:1)").is_own());
        assert_eq!(
            (simple("a.b.Outer$Inner"), simple("Plain")),
            ("Inner", "Plain")
        );
    }

    #[test]
    fn tells_compose_screens_by_their_functions() {
        let mut tracker = Tracker::default();
        let mut at = |time, windows, composed: &[&str]| {
            tracker.place(&tick(time, windows, &[], composed)).title()
        };
        // Before anything is known, the activity is the screen.
        assert_eq!(at(0, 1, &["com.shop.Logo (L.kt:1)"]), "MainActivity");
        let start = [
            "com.shop.AppScreen (A.kt:1)",
            "com.shop.HomeScreen (H.kt:1)",
        ];
        assert_eq!(at(500, 1, &start), "HomeScreen");
        // The screen draws itself again, which is not a move.
        assert_eq!(
            at(
                1000,
                1,
                &[
                    "com.shop.HomeScreen (H.kt:1)",
                    "com.shop.AppScreen (A.kt:1)"
                ]
            ),
            "HomeScreen"
        );
        assert_eq!(at(1500, 1, &["com.shop.CartRoute (C.kt:1)"]), "CartRoute");
        // A sheet of the application's own, drawn with one from the library.
        let sheet = [
            "com.shop.PaySheet (P.kt:1)",
            "androidx.compose.material3.ModalBottomSheet (M.kt:1)",
        ];
        assert_eq!(at(2000, 2, &sheet), "CartRoute › PaySheet");
        assert_eq!(at(2500, 2, &[]), "CartRoute › PaySheet");
        assert_eq!(at(3000, 1, &[]), "CartRoute");
        // One from the library alone, and back to the first screen after a while.
        assert_eq!(
            at(
                3500,
                2,
                &["androidx.compose.material3.AlertDialog (D.kt:1)"]
            ),
            "CartRoute › AlertDialog"
        );
        assert_eq!(at(9000, 1, &["com.shop.HomeScreen (H.kt:1)"]), "HomeScreen");
    }

    #[test]
    fn tells_screens_of_fragments_and_windows() {
        let mut tracker = Tracker::default();
        let place = tracker.place(&tick(
            0,
            1,
            &["com.shop.HostFragment", "com.shop.CartFragment"],
            &[],
        ));
        assert_eq!(
            (place.title().as_str(), place.activity.as_str()),
            ("CartFragment", "MainActivity")
        );
        let fragments = ["com.shop.CartFragment", "com.shop.PayBottomSheet"];
        assert_eq!(
            tracker.place(&tick(500, 2, &fragments, &[])).title(),
            "CartFragment › PayBottomSheet"
        );
        assert_eq!(
            tracker
                .place(&tick(1000, 2, &["com.shop.CartFragment"], &[]))
                .title(),
            "CartFragment › диалог"
        );
        // A menu is not a place of its own.
        let mut menu = tick(1500, 1, &["com.shop.CartFragment"], &[]);
        menu.windows.push("PopupWindow:1f2".into());
        assert_eq!(tracker.place(&menu).title(), "CartFragment");
        // Another activity forgets the screen of the former one.
        let mut other = tick(2000, 1, &[], &[]);
        other.activity = "com.shop.LoginActivity".into();
        assert_eq!(tracker.place(&other).title(), "LoginActivity");
    }
}
