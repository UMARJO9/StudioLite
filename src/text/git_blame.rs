//! Who wrote each line of a file: the output of `git blame --porcelain`.

use std::collections::HashMap;

use crate::text::highlight::Document;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Author {
    /// None for lines that are not in any commit yet.
    pub hash: Option<String>,
    pub name: String,
    /// Unix seconds.
    pub time: i64,
    pub subject: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Blame {
    commits: Vec<Author>,
    /// Places in `commits`; None where git knows another text than the one shown.
    lines: Vec<Option<usize>>,
}

impl Blame {
    pub fn line(&self, line: usize) -> Option<&Author> {
        Some(&self.commits[(*self.lines.get(line)?)?])
    }

    /// The line is from the same commit as the one before it.
    pub fn continues(&self, line: usize) -> bool {
        line > 0 && self.lines.get(line) == self.lines.get(line - 1)
    }

    /// The file may change between reading it and asking git, so each line is compared with
    /// what is on the screen.
    pub fn parse(raw: &str, document: &Document) -> Self {
        let mut blame = Self {
            commits: Vec::new(),
            lines: vec![None; document.lines.len()],
        };
        let mut known: HashMap<&str, usize> = HashMap::new();
        // The commit and the number of the line being described.
        let mut current: Option<(usize, usize)> = None;
        for row in raw.split('\n') {
            if let Some(text) = row.strip_prefix('\t') {
                if let Some((commit, line)) = current.take()
                    && let Some(range) = document.lines.get(line)
                    && document.text[range.clone()] == *text.trim_end_matches('\r')
                {
                    blame.lines[line] = Some(commit);
                }
                continue;
            }
            let (key, value) = row.split_once(' ').unwrap_or((row, ""));
            let Some((commit, _)) = current else {
                // `<hash> <line before> <line now> [lines in the group]`
                let line = value
                    .split(' ')
                    .nth(1)
                    .and_then(|n| n.parse::<usize>().ok());
                if let Some(line) = line.and_then(|n| n.checked_sub(1)) {
                    let commit = *known.entry(key).or_insert_with(|| {
                        let committed = key.bytes().any(|b| b != b'0');
                        blame.commits.push(Author {
                            hash: committed.then(|| key.to_string()),
                            ..Default::default()
                        });
                        blame.commits.len() - 1
                    });
                    current = Some((commit, line));
                }
                continue;
            };
            let commit = &mut blame.commits[commit];
            match key {
                "author" => commit.name = value.into(),
                "author-time" => commit.time = value.parse().unwrap_or(0),
                "summary" => commit.subject = value.into(),
                _ => {}
            }
        }
        blame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_authors_of_lines() {
        let (a, zero) = ("a1".repeat(20), "0".repeat(40));
        let raw = format!(
            "{a} 1 1 2\nauthor Анна Ли\nauthor-mail <a@b>\nauthor-time 1700000000\n\
             summary Add 1 2 3\nboundary\nfilename f\n\tone\r\n{a} 2 2\n\t\ttwo\n\
             {zero} 3 3 1\nauthor Not Committed Yet\nauthor-time 1800000000\nsummary Version\n\
             filename f\n\tnew\n{a} 3 4 1\n\tother\n{a} 9 9 1\n\tfar\n"
        );
        let blame = Blame::parse(&raw, &Document::new("f", "one\r\n\ttwo\nnew\nchanged\n"));
        let anna = blame.line(0).unwrap();
        assert_eq!((anna.name.as_str(), anna.time), ("Анна Ли", 1_700_000_000));
        assert_eq!((&anna.hash, anna.subject.as_str()), (&Some(a), "Add 1 2 3"));
        assert_eq!(blame.line(1), Some(anna));
        assert!(blame.continues(1) && !blame.continues(0) && !blame.continues(2));
        assert_eq!(blame.line(2).unwrap().hash, None);
        assert_eq!(
            (blame.line(3), blame.line(4), blame.line(99)),
            (None, None, None)
        );
    }
}
