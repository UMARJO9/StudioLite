//! What the program did between its answers: how a tool is called in the interface, and which
//! calls are put together under one line.

use std::ops::Range;

use super::chat_protocol::{Item, ItemKind};

/// So many calls in a row are worth folding into one line.
const FOLDED_FROM: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Read,
    Search,
    Edit,
    Command,
    Web,
    Question,
    Plan,
    Agent,
    Other,
}

/// The kind of a tool and its name for the user.
pub fn step(tool: &str) -> (Step, &str) {
    match tool {
        "Read" => (Step::Read, tr!("Чтение", "Read")),
        "Grep" | "Glob" | "LS" => (Step::Search, tr!("Поиск", "Search")),
        "Edit" | "MultiEdit" | "NotebookEdit" => (Step::Edit, tr!("Правка", "Edit")),
        "Write" => (Step::Edit, tr!("Запись", "Write")),
        "Bash" | "PowerShell" => (Step::Command, tr!("Команда", "Command")),
        "WebFetch" => (Step::Web, tr!("Страница", "Page")),
        "WebSearch" => (Step::Web, tr!("Поиск в сети", "Web search")),
        "AskUserQuestion" => (Step::Question, tr!("Вопрос", "Question")),
        "TodoWrite" => (Step::Plan, tr!("Шаги", "Steps")),
        "Task" | "Agent" => (Step::Agent, tr!("Агент", "Agent")),
        name => (Step::Other, name),
    }
}

/// Whether the user would hardly miss it: looking around and thinking, but not changes.
fn is_quiet(item: &Item) -> bool {
    match item.kind {
        ItemKind::Thinking => true,
        ItemKind::Tool => {
            let kind = step(item.tool.as_deref().unwrap_or("")).0;
            item.diff.is_none()
                && !matches!(kind, Step::Question | Step::Plan | Step::Edit | Step::Agent)
        }
        _ => false,
    }
}

/// Stretches of items to be shown as one line. `working` is whether more are still coming: what
/// goes on at the end is then shown as it is.
pub fn groups<'a>(items: impl Iterator<Item = &'a Item>, working: bool) -> Vec<Range<usize>> {
    let mut groups: Vec<Range<usize>> = Vec::new();
    let (mut start, mut calls, mut count) = (None, 0, 0);
    let mut close = |start: &mut Option<usize>, calls: &mut usize, end: usize| {
        if let Some(start) = start.take()
            && *calls >= FOLDED_FROM
        {
            groups.push(start..end);
        }
        *calls = 0;
    };
    for (index, item) in items.enumerate() {
        count = index + 1;
        if is_quiet(item) {
            start.get_or_insert(index);
            calls += usize::from(item.kind == ItemKind::Tool);
        } else {
            close(&mut start, &mut calls, index);
        }
    }
    if !working {
        close(&mut start, &mut calls, count);
    }
    groups
}

pub struct Summary {
    /// `5 шагов`.
    pub title: String,
    /// `чтение 2 · поиск 1`.
    pub parts: String,
    pub failed: usize,
}

pub fn plural(count: usize, one: &str, few: &str, many: &str) -> String {
    let word = match (count % 10, count % 100) {
        _ if super::lang::english() => match count {
            1 => one,
            _ => many,
        },
        (_, 11..=14) => many,
        (1, _) => one,
        (2..=4, _) => few,
        _ => many,
    };
    format!("{count} {word}")
}

pub fn summary<'a>(items: impl Iterator<Item = &'a Item>) -> Summary {
    let mut names: Vec<(String, usize)> = Vec::new();
    let (mut calls, mut failed) = (0, 0);
    for item in items.filter(|item| item.kind == ItemKind::Tool) {
        calls += 1;
        failed += usize::from(item.failed);
        let (kind, name) = step(item.tool.as_deref().unwrap_or(""));
        let name = match kind {
            Step::Other => name.to_string(),
            _ => name.to_lowercase(),
        };
        match names.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => names.push((name, 1)),
        }
    }
    let parts: Vec<String> = names.iter().map(|(n, c)| format!("{n} {c}")).collect();
    Summary {
        title: plural(
            calls,
            tr!("шаг", "step"),
            tr!("шага", "steps"),
            tr!("шагов", "steps"),
        ),
        parts: parts.join(" · "),
        failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::diff::Diff;

    fn call(tool: &str) -> Item {
        let mut item = Item::new(ItemKind::Tool, "x");
        item.tool = Some(tool.into());
        item
    }

    #[test]
    fn puts_quiet_steps_together() {
        let text = |kind| Item::new(kind, "x");
        let mut edit = call("Edit");
        edit.diff = Some(Diff::default());
        let items = [
            text(ItemKind::User),
            text(ItemKind::Thinking),
            call("Read"),
            call("Grep"),
            call("Read"),
            text(ItemKind::Assistant),
            call("Read"),
            call("Read"),
            edit,
            text(ItemKind::Thinking),
            call("Bash"),
            call("Bash"),
            call("mcp__x"),
        ];
        // Two in a row are not worth it, and a change is always seen.
        assert_eq!(groups(items.iter(), false), [1..5, 9..13]);
        assert_eq!(groups(items.iter(), true), vec![1..5; 1]);
        assert!(groups([].iter(), false).is_empty());
    }

    #[test]
    fn sums_steps_up() {
        let mut failed = call("Bash");
        failed.failed = true;
        let items = [
            Item::new(ItemKind::Thinking, "x"),
            call("Read"),
            failed,
            call("Read"),
            call("mcp__Db"),
        ];
        let summary = summary(items.iter());
        assert_eq!(summary.title, "4 шага");
        assert_eq!(summary.parts, "чтение 2 · команда 1 · mcp__Db 1");
        assert_eq!(summary.failed, 1);
        let words = [1, 3, 5, 11, 21, 112].map(|n| plural(n, "шаг", "шага", "шагов"));
        let expected = [
            "1 шаг",
            "3 шага",
            "5 шагов",
            "11 шагов",
            "21 шаг",
            "112 шагов",
        ];
        assert_eq!(words, expected);
    }

    #[test]
    fn counts_in_english() {
        crate::text::lang::set(crate::text::lang::Lang::English);
        let words = [1, 2, 21].map(|n| plural(n, "step", "steps", "steps"));
        assert_eq!(words, ["1 step", "2 steps", "21 steps"]);
    }
}
