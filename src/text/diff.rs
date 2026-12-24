//! Line-by-line differences between two versions of a file.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Unchanged lines shown around a change.
const CONTEXT: usize = 3;
/// Beyond this many line pairs the middle is shown as replaced instead of being compared.
const MAX_PAIRS: usize = 4_000_000;
/// What is kept for display; the counters are always complete.
const MAX_LINES: usize = 400;
const MAX_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Change {
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hunk {
    /// Numbers of the first line in the old and the new version, from 1.
    pub old_start: usize,
    pub new_start: usize,
    pub lines: Vec<(Change, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<Hunk>,
    /// Some of the lines are left out.
    #[serde(default)]
    pub cut: bool,
}

impl Diff {
    fn from_hunks(hunks: Vec<Hunk>) -> Self {
        let mut diff = Self::default();
        let mut room = MAX_LINES;
        for mut hunk in hunks {
            for (change, text) in &mut hunk.lines {
                match change {
                    Change::Same => {}
                    Change::Added => diff.added += 1,
                    Change::Removed => diff.removed += 1,
                }
                if let Some((at, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
                    text.truncate(at);
                    text.push('…');
                }
            }
            diff.cut |= hunk.lines.len() > room;
            hunk.lines.truncate(room);
            room -= hunk.lines.len();
            if !hunk.lines.is_empty() {
                diff.hunks.push(hunk);
            }
        }
        diff
    }

    pub fn between(old: &str, new: &str) -> Self {
        let old: Vec<&str> = old.lines().collect();
        let new: Vec<&str> = new.lines().collect();
        Self::from_hunks(group(&compare(&old, &new)))
    }

    /// Reads the patch the chat program reports after changing a file.
    pub fn from_patch(patch: &Value) -> Option<Self> {
        let hunk = |hunk: &Value| {
            let start = |key: &str| hunk[key].as_u64().unwrap_or(1) as usize;
            let lines = hunk["lines"].as_array()?.iter().filter_map(|line| {
                let line = line.as_str()?;
                let change = match line.chars().next() {
                    Some('+') => Change::Added,
                    Some('-') => Change::Removed,
                    Some(' ') | None => Change::Same,
                    // "\ No newline at end of file"
                    Some(_) => return None,
                };
                Some((change, line.get(1..).unwrap_or("").to_string()))
            });
            Some(Hunk {
                old_start: start("oldStart"),
                new_start: start("newStart"),
                lines: lines.collect(),
            })
        };
        let hunks: Vec<Hunk> = patch.as_array()?.iter().filter_map(hunk).collect();
        (!hunks.is_empty()).then(|| Self::from_hunks(hunks))
    }
}

fn compare<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Change, &'a str)> {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let end = old_rest
        .iter()
        .rev()
        .zip(new_rest.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let a = &old_rest[..old_rest.len() - end];
    let b = &new_rest[..new_rest.len() - end];

    let mut lines: Vec<_> = old[..start].iter().map(|l| (Change::Same, *l)).collect();
    let (mut i, mut j) = (0, 0);
    if a.len() * b.len() <= MAX_PAIRS {
        // common[i][j]: length of the longest common subsequence of a[i..] and b[j..].
        let width = b.len() + 1;
        let mut common = vec![0_u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                common[i * width + j] = if a[i] == b[j] {
                    common[(i + 1) * width + j + 1] + 1
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                lines.push((Change::Same, a[i]));
                (i, j) = (i + 1, j + 1);
            } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
                lines.push((Change::Removed, a[i]));
                i += 1;
            } else {
                lines.push((Change::Added, b[j]));
                j += 1;
            }
        }
    }
    lines.extend(a[i..].iter().map(|l| (Change::Removed, *l)));
    lines.extend(b[j..].iter().map(|l| (Change::Added, *l)));
    lines.extend(old[old.len() - end..].iter().map(|l| (Change::Same, *l)));
    lines
}

/// Keeps the changes with a few lines around them.
fn group(lines: &[(Change, &str)]) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut old_line, mut new_line) = (1, 1);
    // Everything before this index is already in a hunk.
    let mut taken = 0;
    let changed: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].0 != Change::Same)
        .collect();
    let mut next = changed.iter().copied().peekable();
    for (i, (change, _)) in lines.iter().enumerate() {
        while next.peek().is_some_and(|&at| at < i) {
            next.next();
        }
        let near = next.peek().is_some_and(|&at| at <= i + CONTEXT)
            || changed[..changed.partition_point(|&at| at <= i)]
                .last()
                .is_some_and(|&at| at + CONTEXT >= i);
        if near {
            if hunks.is_empty() || taken != i {
                hunks.push(Hunk {
                    old_start: old_line,
                    new_start: new_line,
                    lines: Vec::new(),
                });
            }
            if let Some(hunk) = hunks.last_mut() {
                hunk.lines.push((*change, lines[i].1.to_string()));
            }
            taken = i + 1;
        }
        old_line += usize::from(*change != Change::Added);
        new_line += usize::from(*change != Change::Removed);
    }
    hunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(diff: &Diff) -> Vec<String> {
        let mut out = Vec::new();
        for hunk in &diff.hunks {
            out.push(format!("@{},{}", hunk.old_start, hunk.new_start));
            for (change, text) in &hunk.lines {
                let sign = match change {
                    Change::Same => ' ',
                    Change::Added => '+',
                    Change::Removed => '-',
                };
                out.push(format!("{sign}{text}"));
            }
        }
        out
    }

    #[test]
    fn shows_what_changed_and_where() {
        let diff = Diff::between("раз\nдва\nтри\nчетыре\n", "раз\nдва!\nновая\nтри\nчетыре\n");
        assert_eq!((diff.added, diff.removed), (2, 1));
        assert_eq!(
            show(&diff),
            ["@1,1", " раз", "-два", "+два!", "+новая", " три", " четыре"]
        );
        assert!(Diff::between("a\nb", "a\nb").hunks.is_empty());
        assert_eq!(show(&Diff::between("", "a\nb\n")), ["@1,1", "+a", "+b"]);
        assert_eq!(show(&Diff::between("a\n", "")), ["@1,1", "-a"]);
    }

    #[test]
    fn distant_changes_are_separate() {
        let old: Vec<String> = (1..=30).map(|i| i.to_string()).collect();
        let mut new = old.clone();
        new[4] = "five".into();
        new.remove(20);
        let diff = Diff::between(&old.join("\n"), &new.join("\n"));
        let lines = show(&diff);
        assert_eq!(lines[0], "@2,2");
        assert_eq!(
            &lines[1..9],
            [" 2", " 3", " 4", "-5", "+five", " 6", " 7", " 8"]
        );
        assert_eq!(lines[9], "@18,18");
        assert_eq!(lines[13], "-21");
        assert_eq!(lines.len(), 17);
    }

    #[test]
    fn big_changes_are_cut_but_counted() {
        let new: String = (0..5000).map(|i| format!("n{i}\n")).collect();
        let old: String = (0..5000).map(|i| format!("o{i}\n")).collect();
        let diff = Diff::between(&old, &new);
        assert_eq!((diff.added, diff.removed), (5000, 5000));
        assert!(diff.cut && diff.hunks[0].lines.len() == MAX_LINES);
    }

    #[test]
    fn reads_a_patch() {
        let patch = serde_json::json!([{"oldStart": 7, "newStart": 9,
            "lines": [" a", "-б", "+в", "\\ No newline at end of file"]}]);
        assert_eq!(
            show(&Diff::from_patch(&patch).unwrap()),
            ["@7,9", " a", "-б", "+в"]
        );
        assert_eq!(Diff::from_patch(&serde_json::json!([])), None);
        assert_eq!(Diff::from_patch(&Value::Null), None);
    }
}
