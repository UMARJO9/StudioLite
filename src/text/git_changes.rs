//! Files changed by a commit, as a list and as a tree of folders.

use std::collections::{BTreeMap, HashMap};

use crate::backend::git::GitStatusKind;

#[derive(Debug, Clone, PartialEq)]
pub struct ChangedFile {
    /// From the root of the repository.
    pub path: String,
    /// The former path of a renamed file.
    pub renamed_from: Option<String>,
    pub kind: GitStatusKind,
    /// Lines added and removed; None for files that are not text.
    pub lines: Option<(u32, u32)>,
}

/// Reads the output of `git diff-tree -z` with `--name-status` and with `--numstat`.
pub fn parse(statuses: &str, numbers: &str) -> Vec<ChangedFile> {
    let mut counts = HashMap::new();
    let mut fields = numbers.split('\0');
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // A rename has both paths in fields of their own.
        let path = if path.is_empty() {
            fields.next();
            fields.next().unwrap_or("")
        } else {
            path
        };
        counts.insert(path, added.parse().ok().zip(removed.parse().ok()));
    }

    let mut files = Vec::new();
    let mut fields = statuses.split('\0');
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        let moved = status.starts_with(['R', 'C']);
        let (path, from) = match moved {
            true => (fields.next().unwrap_or(""), Some(path.to_string())),
            false => (path, None),
        };
        files.push(ChangedFile {
            path: path.into(),
            renamed_from: from.filter(|_| status.starts_with('R')),
            kind: match status.as_bytes().first() {
                Some(b'A' | b'C') => GitStatusKind::Added,
                Some(b'D') => GitStatusKind::Deleted,
                _ => GitStatusKind::Modified,
            },
            lines: counts.get(path).copied().flatten(),
        });
    }
    files
}

#[derive(Debug, PartialEq)]
pub enum Row {
    Folder {
        /// Several names if there is nothing else in the outer ones: `app/src/main`.
        name: String,
        path: String,
        depth: usize,
        /// Changed files inside, however deep.
        count: usize,
    },
    File {
        /// In the list of files.
        index: usize,
        depth: usize,
    },
}

impl Row {
    pub fn depth(&self) -> usize {
        match self {
            Self::Folder { depth, .. } | Self::File { depth, .. } => *depth,
        }
    }
}

#[derive(Default)]
struct Folder<'a> {
    folders: BTreeMap<&'a str, Folder<'a>>,
    files: BTreeMap<&'a str, usize>,
}

impl Folder<'_> {
    fn count(&self) -> usize {
        self.files.len() + self.folders.values().map(Self::count).sum::<usize>()
    }

    fn flatten(&self, path: &str, depth: usize, rows: &mut Vec<Row>) {
        for (name, folder) in &self.folders {
            let (mut name, mut folder) = (name.to_string(), folder);
            while folder.files.is_empty()
                && folder.folders.len() == 1
                && let Some((inner, next)) = folder.folders.first_key_value()
            {
                name = format!("{name}/{inner}");
                folder = next;
            }
            let path = format!("{path}{name}/");
            rows.push(Row::Folder {
                name,
                path: path.clone(),
                depth,
                count: folder.count(),
            });
            folder.flatten(&path, depth + 1, rows);
        }
        let files = self.files.values();
        rows.extend(files.map(|index| Row::File {
            index: *index,
            depth,
        }));
    }
}

/// Folders first, everything by name.
pub fn tree(files: &[ChangedFile]) -> Vec<Row> {
    let mut root = Folder::default();
    for (index, file) in files.iter().enumerate() {
        let mut parts: Vec<&str> = file.path.split('/').collect();
        let name = parts.pop().unwrap_or("");
        let mut folder = &mut root;
        for part in parts {
            folder = folder.folders.entry(part).or_default();
        }
        folder.files.insert(name, index);
    }
    let mut rows = Vec::new();
    root.flatten("", 0, &mut rows);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_changes_and_makes_a_tree() {
        let statuses = "M\0app/src/A.kt\0R087\0old.kt\0app/src/ui/B.kt\0A\0logo.png\0D\0app/x/C\0";
        let numbers = "3\t1\tapp/src/A.kt\x002\t0\t\0old.kt\0app/src/ui/B.kt\0-\t-\tlogo.png\x000\t9\tapp/x/C\0";
        let files = parse(statuses, numbers);
        let short: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.kind, f.lines))
            .collect();
        assert_eq!(
            short,
            [
                ("app/src/A.kt", GitStatusKind::Modified, Some((3, 1))),
                ("app/src/ui/B.kt", GitStatusKind::Modified, Some((2, 0))),
                ("logo.png", GitStatusKind::Added, None),
                ("app/x/C", GitStatusKind::Deleted, Some((0, 9))),
            ]
        );
        assert_eq!(files[1].renamed_from.as_deref(), Some("old.kt"));
        assert!(parse("", "").is_empty());

        let show = |files: &[ChangedFile]| -> Vec<String> {
            let text = |row: &Row| match row {
                Row::Folder {
                    name, depth, count, ..
                } => format!("{depth} {name}/ {count}"),
                Row::File { index, depth } => format!("{depth} {}", files[*index].path),
            };
            tree(files).iter().map(text).collect()
        };
        let expected = [
            "0 app/ 3",
            "1 src/ 2",
            "2 ui/ 1",
            "3 app/src/ui/B.kt",
            "2 app/src/A.kt",
            "1 x/ 1",
            "2 app/x/C",
            "0 logo.png",
        ];
        assert_eq!(show(&files), expected);
        assert_eq!(show(&files[1..2]), ["0 app/src/ui/ 1", "1 app/src/ui/B.kt"]);
    }
}
