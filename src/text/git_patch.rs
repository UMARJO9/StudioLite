//! What a commit has changed in one file, line by line.

use super::highlight::Document;

/// More lines than anyone reads; the rest is left out.
const MAX_ROWS: usize = 20_000;
/// Minified files have lines of megabytes.
const MAX_LINE_CHARS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Same,
    Added,
    Removed,
    /// Not a line of the file: skipped lines or a remark.
    Note,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PatchRow {
    pub kind: Kind,
    pub text: String,
    /// Line numbers before and after the commit.
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// Where the coloured text is: in `documents`, and the line there.
    place: Option<(usize, usize)>,
}

#[derive(Debug, Default)]
pub struct Patch {
    pub rows: Vec<PatchRow>,
    /// Both sides of every hunk apart, so that colours do not leak from one into another.
    documents: Vec<Document>,
    pub longest: usize,
    pub binary: bool,
    /// Lines differ only in how they end (Windows or Unix).
    pub only_line_ends: bool,
    /// Some of the lines are left out.
    pub cut: bool,
}

/// The first line and the number of lines.
type Range = (usize, usize);

/// `12,3` of `@@ -12,3 +14,5 @@`
fn range(text: &str) -> Option<Range> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

/// The ranges of a hunk and the line it is in, usually the name of a function.
fn hunk(line: &str) -> Option<(Range, Range, &str)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, title) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    Some((range(old)?, range(new)?, title.trim()))
}

impl Patch {
    /// Reads the output of `git diff-tree -p` for one file.
    pub fn parse(path: &str, raw: &str) -> Self {
        let mut patch = Self::default();
        let name = path.rsplit('/').next().unwrap_or(path);
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        let mut noted = false;
        let mut sides = [String::new(), String::new()];
        let mut counts = [0, 0];
        let (mut old, mut new) = (0, 0);
        // Lines the hunk still has on each side: a removed `-- x` looks like a header otherwise.
        let (mut old_left, mut new_left) = (0, 0);
        for line in raw.split('\n') {
            if patch.rows.len() >= MAX_ROWS {
                patch.cut = true;
                break;
            }
            if old_left == 0 && new_left == 0 {
                if let Some((from, to, title)) = hunk(line) {
                    patch.finish_hunk(name, &mut sides, &mut counts);
                    if from.0 > 1 || to.0 > 1 || !patch.rows.is_empty() {
                        patch.note(format!("⋯ {title}").trim());
                    }
                    ((old, old_left), (new, new_left)) = (from, to);
                } else if line.starts_with("Binary files ") {
                    patch.binary = true;
                } else if line.starts_with('\\') {
                    patch.note(tr!(
                        "Нет перевода строки в конце файла",
                        "No newline at the end of the file"
                    ));
                    noted = true;
                }
                continue;
            }
            let (kind, text) = match line.split_at_checked(1) {
                Some(("+", text)) => (Kind::Added, text),
                Some(("-", text)) => (Kind::Removed, text),
                Some((" ", text)) => (Kind::Same, text),
                Some(("\\", _)) => {
                    patch.note(tr!(
                        "Нет перевода строки в конце файла",
                        "No newline at the end of the file"
                    ));
                    noted = true;
                    continue;
                }
                _ => continue,
            };
            let mut text: String = text.strip_suffix('\r').unwrap_or(text).replace('\r', " ");
            match kind {
                Kind::Added => added.push(text.clone()),
                Kind::Removed => removed.push(text.clone()),
                _ => {}
            }
            if let Some((at, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
                text.truncate(at);
                text.push('…');
                patch.cut = true;
            }
            let (in_old, in_new) = (kind != Kind::Added, kind != Kind::Removed);
            let side = usize::from(in_new);
            patch.rows.push(PatchRow {
                kind,
                old: in_old.then_some(old),
                new: in_new.then_some(new),
                place: Some((patch.documents.len() + side, counts[side])),
                text: text.clone(),
            });
            // Tabs are drawn wider than one character.
            let tabs = text.matches('\t').count();
            patch.longest = patch.longest.max(text.chars().count() + tabs * 3);
            for (side, inside) in [in_old, in_new].into_iter().enumerate() {
                if inside {
                    sides[side].push_str(&text);
                    sides[side].push('\n');
                    counts[side] += 1;
                }
            }
            if in_old {
                old += 1;
                old_left = old_left.saturating_sub(1);
            }
            if in_new {
                new += 1;
                new_left = new_left.saturating_sub(1);
            }
        }
        patch.finish_hunk(name, &mut sides, &mut counts);
        patch.only_line_ends = !patch.cut && !noted && !added.is_empty() && added == removed;
        patch
    }

    fn note(&mut self, text: &str) {
        self.longest = self.longest.max(text.chars().count());
        self.rows.push(PatchRow {
            kind: Kind::Note,
            text: text.into(),
            old: None,
            new: None,
            place: None,
        });
    }

    fn finish_hunk(&mut self, name: &str, sides: &mut [String; 2], counts: &mut [usize; 2]) {
        if *counts != [0, 0] {
            let documents = sides.iter().map(|side| Document::new(name, side));
            self.documents.extend(documents);
            *sides = Default::default();
            *counts = [0, 0];
        }
    }

    /// The coloured text of a row and the line in it; None for a remark.
    pub fn document(&self, row: usize) -> Option<(&Document, usize)> {
        let (document, line) = self.rows[row].place?;
        Some((&self.documents[document], line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(patch: &Patch) -> Vec<String> {
        let number = |n: Option<usize>| n.map_or("·".into(), |n| n.to_string());
        let rows = patch.rows.iter().enumerate();
        rows.map(|(index, row)| {
            if let Some((document, line)) = patch.document(index) {
                assert_eq!(document.text[document.lines[line].clone()], row.text);
            }
            let kind = format!("{:?}", row.kind);
            format!(
                "{} {} {} {}",
                &kind[..1],
                number(row.old),
                number(row.new),
                row.text
            )
        })
        .collect()
    }

    #[test]
    fn reads_a_patch() {
        let raw = "diff --git a/a.sql b/a.sql\nindex 1..2 100644\n--- a/a.sql\n+++ b/a.sql\n\
                   @@ -1,3 +1,3 @@\n one\n--- old\n+++ new\n+more\n-gone\n\
                   @@ -10 +10,2 @@ fun name()\n-x\r\n+y\n+z\n\\ No newline at end of file\n";
        let patch = Patch::parse("dir/a.sql", raw);
        assert_eq!(
            show(&patch),
            [
                "S 1 1 one",
                "R 2 · -- old",
                "A · 2 ++ new",
                "A · 3 more",
                "R 3 · gone",
                "N · · ⋯ fun name()",
                "R 10 · x",
                "A · 10 y",
                "A · 11 z",
                "N · · Нет перевода строки в конце файла",
            ]
        );
        assert!(!patch.binary && !patch.cut && !patch.only_line_ends);
    }

    #[test]
    fn notices_special_cases() {
        let binary = Patch::parse("a.png", "Binary files a/a.png and b/a.png differ\n");
        assert!(binary.binary && binary.rows.is_empty());
        let ends = Patch::parse("a", "@@ -1,2 +1,2 @@\n-a\r\n-b\r\n+a\n+b\n");
        assert!(ends.only_line_ends);
        assert!(Patch::parse("a", "").rows.is_empty());
        let long = format!("@@ -0,0 +1,30000 @@\n{}", "+x\n".repeat(30_000));
        let long = Patch::parse("a", &long);
        assert!(long.cut && long.rows.len() == MAX_ROWS);
    }
}
