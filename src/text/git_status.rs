//! Looks up the git status of any path, folders included.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::backend::git::{GitFileStatus, GitStatusKind as Kind};

#[derive(Default)]
pub struct StatusIndex {
    /// Exact paths reported by git.
    files: HashMap<PathBuf, Kind>,
    /// Aggregated status of every directory that contains changes.
    dirs: HashMap<PathBuf, Kind>,
    /// git reports a wholly untracked directory as one entry; everything inside is untracked.
    untracked_dirs: Vec<PathBuf>,
}

/// A folder is green only if everything changed inside is new; a deletion makes it "modified".
fn merge(existing: Option<Kind>, incoming: Kind) -> Kind {
    let incoming = match incoming {
        Kind::Untracked => Kind::Added,
        Kind::Deleted => Kind::Modified,
        other => other,
    };
    match existing {
        None => incoming,
        Some(kind) if kind == incoming => kind,
        Some(Kind::Conflict) => Kind::Conflict,
        Some(_) if incoming == Kind::Conflict => Kind::Conflict,
        Some(_) => Kind::Modified,
    }
}

impl StatusIndex {
    pub fn new(entries: Vec<GitFileStatus>, root: &Path) -> Self {
        let mut index = Self::default();
        for entry in entries {
            let path = PathBuf::from(entry.path);
            for dir in path.ancestors().skip(1) {
                if dir == root || !dir.starts_with(root) {
                    break;
                }
                let merged = merge(index.dirs.get(dir).copied(), entry.status);
                index.dirs.insert(dir.to_path_buf(), merged);
            }
            if entry.is_dir && entry.status == Kind::Untracked {
                index.untracked_dirs.push(path.clone());
            }
            index.files.insert(path, entry.status);
        }
        index
    }

    /// Everything git has reported inside `root`: paths from there with `/` between folders.
    pub fn inside(&self, root: &Path) -> Vec<(String, Kind)> {
        let files = self.files.iter().filter_map(|(path, kind)| {
            let parts = path.strip_prefix(root).ok()?.iter();
            let parts: Vec<_> = parts.map(|part| part.to_string_lossy()).collect();
            Some((parts.join("/"), *kind))
        });
        files.filter(|(path, _)| !path.is_empty()).collect()
    }

    pub fn get(&self, path: &str) -> Option<Kind> {
        let path = Path::new(path);
        self.files
            .get(path)
            .or_else(|| self.dirs.get(path))
            .copied()
            .or_else(|| {
                let inside = self.untracked_dirs.iter().any(|dir| path.starts_with(dir));
                inside.then_some(Kind::Untracked)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_statuses_up_the_tree() {
        let entries = [
            ("/repo/app/src/Main.kt", Kind::Modified, false),
            ("/repo/app/src/New.kt", Kind::Added, false),
            ("/repo/lib/a/One.kt", Kind::Untracked, false),
            ("/repo/lib/a/Two.kt", Kind::Added, false),
            ("/repo/fresh", Kind::Untracked, true),
            ("/repo/core/Gone.kt", Kind::Deleted, false),
            ("/repo/merge/x/Both.kt", Kind::Conflict, false),
            ("/repo/merge/Ok.kt", Kind::Modified, false),
        ];
        let entries = entries.map(|(path, status, is_dir)| GitFileStatus {
            path: path.into(),
            status,
            is_dir,
        });
        let index = StatusIndex::new(entries.into(), Path::new("/repo"));
        let cases = [
            ("/repo/app/src/Main.kt", Some(Kind::Modified)),
            ("/repo/core/Gone.kt", Some(Kind::Deleted)),
            ("/repo/app/src/Clean.kt", None),
            ("/repo/app", Some(Kind::Modified)),
            ("/repo/app/src", Some(Kind::Modified)),
            ("/repo", None),
            ("/repo/lib", Some(Kind::Added)),
            ("/repo/lib/a", Some(Kind::Added)),
            ("/repo/core", Some(Kind::Modified)),
            ("/repo/merge", Some(Kind::Conflict)),
            ("/repo/fresh", Some(Kind::Untracked)),
            ("/repo/fresh/deep/File.kt", Some(Kind::Untracked)),
            ("/repo/freshness.txt", None),
        ];
        for (path, expected) in cases {
            assert_eq!(index.get(path), expected, "{path}");
        }
        let mut inside = index.inside(Path::new("/repo/lib"));
        inside.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [("a/One.kt", Kind::Untracked), ("a/Two.kt", Kind::Added)];
        assert_eq!(inside, expected.map(|(path, kind)| (path.into(), kind)));
    }
}
