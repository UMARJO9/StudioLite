//! What to suggest while a message is written: files after `@`, commands after `/`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Command,
}

/// The word being typed that suggestions are for.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub kind: Kind,
    /// Where the `@` or `/` is, in characters.
    pub start: usize,
    /// What follows it, up to the cursor.
    pub text: String,
}

/// Looks at the word that ends at `cursor` (in characters).
pub fn query_at(text: &str, cursor: usize) -> Option<Query> {
    let before: Vec<char> = text.chars().take(cursor).collect();
    let start = before
        .iter()
        .rposition(|c| c.is_whitespace())
        .map_or(0, |i| i + 1);
    let kind = match before.get(start)? {
        '@' => Kind::File,
        // A command is always the first thing in a message.
        '/' if start == 0 => Kind::Command,
        _ => return None,
    };
    Some(Query {
        kind,
        start,
        text: before[start + 1..].iter().collect(),
    })
}

/// How well `text` answers the query; less is better.
fn score(text: &str, query: &str) -> Option<usize> {
    let name = text.rsplit(['/', '\\', ':']).next().unwrap_or(text);
    if name.starts_with(query) {
        Some(0)
    } else if name.contains(query) {
        Some(1)
    } else if text.contains(query) {
        Some(2)
    } else {
        let mut chars = text.chars();
        query.chars().all(|q| chars.any(|c| c == q)).then_some(3)
    }
}

/// Indices of the best matches, the best first.
pub fn best<'a>(
    candidates: impl IntoIterator<Item = &'a str>,
    query: &str,
    limit: usize,
) -> Vec<usize> {
    let query = query.to_lowercase();
    let mut found: Vec<(usize, usize, usize)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(i, text)| Some((score(&text.to_lowercase(), &query)?, text.len(), i)))
        .collect();
    if query.is_empty() {
        found.sort_unstable_by_key(|found| found.2);
    } else {
        found.sort_unstable();
    }
    found.into_iter().take(limit).map(|found| found.2).collect()
}

/// Replaces the query with the chosen suggestion. Returns the text and the cursor after it.
pub fn insert(text: &str, cursor: usize, query: &Query, choice: &str) -> (String, usize) {
    let chosen = match query.kind {
        Kind::File if choice.contains(char::is_whitespace) => format!("@\"{choice}\" "),
        Kind::File => format!("@{choice} "),
        Kind::Command => format!("/{choice} "),
    };
    let start: String = text.chars().take(query.start).collect();
    let rest: String = text.chars().skip(cursor).collect();
    let rest = rest.strip_prefix(' ').unwrap_or(&rest);
    let position = query.start + chosen.chars().count();
    (format!("{start}{chosen}{rest}"), position)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_word_being_typed() {
        let query = |text: &str| query_at(text, text.chars().count()).map(|q| (q.kind, q.text));
        assert_eq!(query("смотри @Ma"), Some((Kind::File, "Ma".into())));
        assert_eq!(query("@"), Some((Kind::File, String::new())));
        assert_eq!(query("/comp"), Some((Kind::Command, "comp".into())));
        assert_eq!(query("папка /comp"), None);
        assert_eq!(query("mail@host"), None);
        assert_eq!(query("@a "), None);
        assert_eq!(query(""), None);
        assert_eq!(query_at("@один два", 3).unwrap().text, "од");
    }

    #[test]
    fn ranks_names_before_folders() {
        let files = ["app/main/x.kt", "docs/remain.md", "app/Main.kt", "m/a/i/n"];
        assert_eq!(best(files, "main", 9), [2, 1, 0, 3]);
        assert_eq!(best(files, "main", 2), [2, 1]);
        assert_eq!(best(files, "", 2), [0, 1]);
        assert!(best(files, "zz", 9).is_empty());
    }

    #[test]
    fn inserts_the_choice() {
        let query = query_at("см. @Ma и", 7).unwrap();
        let (text, cursor) = insert("см. @Ma и", 7, &query, "app/Main.kt");
        assert_eq!(text, "см. @app/Main.kt и");
        assert_eq!(text.chars().skip(cursor).collect::<String>(), "и");
        let query = query_at("@a", 2).unwrap();
        assert_eq!(insert("@a", 2, &query, "a b.txt").0, "@\"a b.txt\" ");
    }
}
