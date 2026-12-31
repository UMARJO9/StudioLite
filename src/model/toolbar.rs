//! What the bar at the top holds: the user chooses the order of its parts and which are shown.

use serde::{Deserialize, Serialize};

use super::Model;

const KEY: &str = "toolbar";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Item {
    Project,
    Git,
    Device,
    Mirror,
    Target,
    Build,
    Package,
    Tests,
    Gradle,
    Chat,
    Network,
    Logcat,
    Screens,
    Performance,
    Settings,
}

/// In the order they have until the user changes it.
pub const ALL: [Item; 15] = [
    Item::Project,
    Item::Git,
    Item::Device,
    Item::Mirror,
    Item::Target,
    Item::Build,
    Item::Package,
    Item::Tests,
    Item::Gradle,
    Item::Chat,
    Item::Network,
    Item::Logcat,
    Item::Screens,
    Item::Performance,
    Item::Settings,
];

impl Item {
    pub fn title(self) -> &'static str {
        match self {
            Self::Project => tr!("Открыть проект и его имя", "Open project and its name"),
            Self::Git => tr!("Ветка git", "Git branch"),
            Self::Device => tr!("Список устройств", "Device list"),
            Self::Mirror => tr!("Экран устройства", "Device screen"),
            Self::Target => tr!("Модуль и вариант сборки", "Module and build variant"),
            Self::Build => tr!("Сборка, остановка, очистка", "Build, stop, clean"),
            Self::Package => tr!("Сборка APK и AAB", "Build APK and AAB"),
            Self::Tests => tr!("Unit-тесты", "Unit tests"),
            Self::Gradle => tr!("Любая задача Gradle", "Any Gradle task"),
            Self::Chat => tr!("Чат", "Chat"),
            Self::Network => tr!("Сеть", "Network"),
            Self::Logcat => "Logcat",
            Self::Screens => tr!("Экраны", "Screens"),
            Self::Performance => tr!("Производительность", "Performance"),
            Self::Settings => tr!("Настройки", "Settings"),
        }
    }
}

/// As kept in the settings. Names, so that a part unknown to this version does no harm.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    order: Vec<String>,
    #[serde(default)]
    hidden: Vec<String>,
}

fn named(names: &[String]) -> Vec<Item> {
    let mut items = Vec::new();
    for name in names {
        let item = serde_json::from_value(serde_json::Value::String(name.clone()));
        if let Ok(item) = item
            && !items.contains(&item)
        {
            items.push(item);
        }
    }
    items
}

fn name(item: Item) -> String {
    let value = serde_json::to_value(item).unwrap_or_default();
    value.as_str().unwrap_or_default().to_string()
}

pub struct Toolbar {
    /// Every part, the hidden ones too.
    pub order: Vec<Item>,
    pub hidden: Vec<Item>,
}

impl Default for Toolbar {
    fn default() -> Self {
        Self {
            order: ALL.to_vec(),
            hidden: Vec::new(),
        }
    }
}

impl Toolbar {
    fn restore(saved: Saved) -> Self {
        let mut order = named(&saved.order);
        // A part that came with a newer version goes after the one it follows by default.
        for (at, item) in ALL.into_iter().enumerate() {
            if order.contains(&item) {
                continue;
            }
            let mut before = ALL[..at].iter().rev();
            let after = before.find_map(|other| order.iter().position(|o| o == other));
            order.insert(after.map_or(0, |index| index + 1), item);
        }
        Self {
            order,
            hidden: named(&saved.hidden),
        }
    }

    fn saved(&self) -> Saved {
        Saved {
            order: self.order.iter().copied().map(name).collect(),
            hidden: self.hidden.iter().copied().map(name).collect(),
        }
    }

    pub fn is_shown(&self, item: Item) -> bool {
        !self.hidden.contains(&item)
    }

    /// The parts to show, in order.
    pub fn shown(&self) -> Vec<Item> {
        let shown = self.order.iter().copied();
        shown.filter(|item| self.is_shown(*item)).collect()
    }

    pub fn is_default(&self) -> bool {
        self.order == ALL && self.hidden.is_empty()
    }

    /// Moves the part at `from` to before the part that is at `slot` now; `slot` may be the
    /// length, for the end.
    fn move_to(&mut self, from: usize, slot: usize) {
        if from >= self.order.len() {
            return;
        }
        let item = self.order.remove(from);
        let at = if slot > from { slot - 1 } else { slot };
        self.order.insert(at.min(self.order.len()), item);
    }
}

impl Model {
    pub(super) fn restore_toolbar(&mut self) {
        self.toolbar = Toolbar::restore(self.setting(KEY).unwrap_or_default());
    }

    fn save_toolbar(&mut self) {
        self.save_setting(KEY, self.toolbar.saved());
    }

    pub fn move_toolbar_item(&mut self, from: usize, slot: usize) {
        self.toolbar.move_to(from, slot);
        self.save_toolbar();
    }

    /// Moves a part to before the one that is at `slot` among those shown; `slot` may be their
    /// number, for the end.
    pub fn move_shown_toolbar_item(&mut self, item: Item, slot: usize) {
        let shown = self.toolbar.shown();
        let Some(at) = shown.iter().position(|other| *other == item) else {
            return;
        };
        // It is there already, whatever hidden parts are around it.
        if slot == at || slot == at + 1 {
            return;
        }
        let order = &self.toolbar.order;
        let place = |item: &Item| order.iter().position(|other| other == item);
        let to = match shown.get(slot) {
            Some(next) => place(next),
            None => shown.last().and_then(place).map(|last| last + 1),
        };
        if let (Some(from), Some(to)) = (place(&item), to) {
            self.move_toolbar_item(from, to);
        }
    }

    pub fn show_toolbar_item(&mut self, item: Item, shown: bool) {
        self.toolbar.hidden.retain(|hidden| *hidden != item);
        if !shown {
            self.toolbar.hidden.push(item);
        }
        self.save_toolbar();
    }

    pub fn reset_toolbar(&mut self) {
        self.toolbar = Toolbar::default();
        self.save_toolbar();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::TestModel;

    #[test]
    fn moves_parts() {
        let mut bar = Toolbar::default();
        bar.move_to(0, 3);
        assert_eq!(bar.order[..3], [Item::Git, Item::Device, Item::Project]);
        bar.move_to(2, 0);
        assert_eq!(bar.order, ALL);
        // To the very end and back, and to where it is already.
        bar.move_to(1, ALL.len());
        assert_eq!(bar.order.last(), Some(&Item::Git));
        bar.move_to(ALL.len() - 1, 1);
        bar.move_to(4, 4);
        bar.move_to(4, 5);
        bar.move_to(99, 0);
        assert_eq!(bar.order, ALL);
        assert!(bar.is_default());
    }

    #[test]
    fn restores_what_was_saved_by_another_version() {
        // No screen of the device then, one part that is gone since, one named twice.
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect();
        let saved = Saved {
            order: names(&["chat", "device", "gone", "build", "chat", "project"]),
            hidden: names(&["chat", "gone"]),
        };
        let bar = Toolbar::restore(saved);
        let expected = [
            Item::Chat,
            Item::Network,
            Item::Logcat,
            Item::Screens,
            Item::Performance,
            Item::Settings,
            Item::Device,
            Item::Mirror,
            Item::Target,
            Item::Build,
            Item::Package,
            Item::Tests,
            Item::Gradle,
            Item::Project,
            Item::Git,
        ];
        assert_eq!(bar.order, expected);
        assert_eq!(bar.hidden, [Item::Chat]);
        assert_eq!(bar.shown().len(), 14);
        assert!(Toolbar::restore(Saved::default()).is_default());
    }

    #[test]
    fn moves_among_the_shown_parts() {
        let mut m = TestModel::new("toolbar-shown");
        m.show_toolbar_item(Item::Git, false);
        m.show_toolbar_item(Item::Settings, false);
        // Next to itself is where it is, with a hidden part between or not.
        m.move_shown_toolbar_item(Item::Project, 0);
        m.move_shown_toolbar_item(Item::Project, 1);
        m.move_shown_toolbar_item(Item::Git, 5);
        assert_eq!(m.toolbar.order, ALL);
        m.move_shown_toolbar_item(Item::Project, 2);
        assert_eq!(m.toolbar.shown()[..2], [Item::Device, Item::Project]);
        let count = m.toolbar.shown().len();
        m.move_shown_toolbar_item(Item::Device, count);
        assert_eq!(m.toolbar.shown().last(), Some(&Item::Device));
        m.move_shown_toolbar_item(Item::Device, 0);
        assert_eq!(m.toolbar.shown()[0], Item::Device);
        assert_eq!(m.toolbar.order.len(), ALL.len());
    }

    #[test]
    fn the_choice_is_kept() {
        let mut m = TestModel::new("toolbar");
        m.show_toolbar_item(Item::Screens, false);
        m.show_toolbar_item(Item::Screens, false);
        m.move_toolbar_item(ALL.len() - 1, 0);
        m.settings.flush();
        let mut again = m.another();
        again.start();
        assert_eq!(again.toolbar.order[0], Item::Settings);
        assert_eq!(again.toolbar.hidden, [Item::Screens]);
        again.show_toolbar_item(Item::Screens, true);
        assert!(again.toolbar.hidden.is_empty());
        again.reset_toolbar();
        assert!(again.toolbar.is_default());
    }
}
