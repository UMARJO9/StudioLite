//! Finding files by name and lines by what is in them.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// How much of a long line is shown.
const MAX_SNIPPET: usize = 220;
/// What is kept before the match when the start of a line is cut off.
const BEFORE: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct NameHit {
    /// Relative to the project.
    pub path: String,
    /// Matched parts of the path, in bytes.
    pub marks: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextHit {
    pub path: String,
    /// From zero.
    pub line: usize,
    /// The first match, in characters of the line.
    pub place: Range<usize>,
    /// The line without its indent, or a part of it.
    pub snippet: String,
    /// Matched parts of the snippet, in bytes.
    pub marks: Vec<Range<usize>>,
}

/// `Main.kt:42` is a name and a line, the first line being zero here.
pub fn split_line(query: &str) -> (&str, Option<usize>) {
    if let Some((name, number)) = query.rsplit_once(':')
        && !name.is_empty()
        && let Ok(number) = number.parse::<usize>()
    {
        return (name, Some(number.saturating_sub(1)));
    }
    (query, None)
}

// --- names ------------------------------------------------------------------------------------

fn small(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn find(text: &[char], word: &[char]) -> Option<usize> {
    text.windows(word.len()).position(|part| part == word)
}

/// `mact` or `MA` for `MainActivity`: every letter follows the previous one or starts a word.
/// Returns the places of the letters.
fn humps(name: &[char], lower: &[char], word: &[char]) -> Option<Vec<usize>> {
    let starts = |i: usize| {
        let (before, this) = (i.checked_sub(1).map(|b| name[b]), name[i]);
        before.is_none_or(|before| {
            !before.is_alphanumeric()
                || (this.is_uppercase() && !before.is_uppercase())
                || (this.is_ascii_digit() && !before.is_ascii_digit())
        })
    };
    // From each letter of the word at each place it can only fail once.
    let mut failed = vec![false; word.len() * name.len()];
    let mut places: Vec<usize> = Vec::new();
    let mut from = 0;
    loop {
        let done = places.len();
        if done == word.len() {
            return Some(places);
        }
        let next = places.last().map(|last| last + 1);
        let fits = |i: &usize| {
            lower[*i] == word[done]
                && (next == Some(*i) || starts(*i))
                && !failed[done * name.len() + *i]
        };
        match (from..name.len()).find(fits) {
            Some(place) => {
                places.push(place);
                from = place + 1;
            }
            None => {
                let last = places.pop()?;
                failed[places.len() * name.len() + last] = true;
                from = places.last().map_or(0, |last| last + 1);
            }
        }
    }
}

/// How well a path answers one word (less is better), and which characters did.
fn match_word(
    path: &[char],
    lower: &[char],
    name_at: usize,
    word: &[char],
) -> Option<(u8, Vec<usize>)> {
    let name = &lower[name_at..];
    let run = |start: usize| (start..start + word.len()).collect::<Vec<_>>();
    if name.starts_with(word) {
        let rest = name.get(word.len());
        let whole = rest.is_none_or(|c| *c == '.');
        return Some((u8::from(!whole), run(name_at)));
    }
    if let Some(places) = humps(&path[name_at..], name, word) {
        return Some((2, places.into_iter().map(|i| i + name_at).collect()));
    }
    if let Some(at) = find(name, word) {
        return Some((3, run(name_at + at)));
    }
    find(lower, word).map(|at| (4, run(at)))
}

/// Characters to ranges of bytes, neighbours together.
fn ranges(path: &str, mut places: Vec<usize>) -> Vec<Range<usize>> {
    places.sort_unstable();
    places.dedup();
    let mut places = places.into_iter().peekable();
    let mut result: Vec<Range<usize>> = Vec::new();
    for (index, (at, c)) in path.char_indices().enumerate() {
        if places.next_if_eq(&index).is_none() {
            continue;
        }
        let end = at + c.len_utf8();
        match result.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => result.push(at..end),
        }
    }
    result
}

/// The best matches, the best first, and how many there are in all. Every word of the query has
/// to be in the path.
pub fn names(files: &[String], query: &str, limit: usize) -> (Vec<NameHit>, usize) {
    let query = query.replace('\\', "/");
    let words: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|word| word.chars().map(small).collect())
        .collect();
    if words.is_empty() {
        return Default::default();
    }
    let mut found = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let path: Vec<char> = file.chars().collect();
        let lower: Vec<char> = path.iter().copied().map(small).collect();
        let name_at = path.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
        let mut worst = 0;
        let mut places = Vec::new();
        let all = words.iter().all(|word| {
            let Some((rank, new)) = match_word(&path, &lower, name_at, word) else {
                return false;
            };
            worst = worst.max(rank);
            places.extend(new);
            true
        });
        if all {
            let key = (worst, kind_rank(file), path.len() - name_at, path.len());
            found.push((key, index, places));
        }
    }
    let total = found.len();
    found.sort_unstable_by_key(|(key, index, _)| (*key, *index));
    let hits = found.into_iter().take(limit).map(|(_, index, places)| {
        let path = files[index].clone();
        let marks = ranges(&path, places);
        NameHit { path, marks }
    });
    (hits.collect(), total)
}

// --- content ----------------------------------------------------------------------------------

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    end.to_ascii_lowercase()
}

/// Code comes first, then what people write by hand, then what programs do.
pub fn kind_rank(path: &str) -> u8 {
    match extension(path).as_str() {
        "kt" | "java" | "swift" | "dart" | "rs" | "c" | "cpp" | "h" => 0,
        "xml" | "kts" | "gradle" | "toml" | "properties" | "pro" => 1,
        "json" | "lock" | "svg" | "txt" | "log" | "csv" | "bat" => 3,
        _ => 2,
    }
}

/// Not worth reading in search of text.
pub fn is_binary_name(path: &str) -> bool {
    const BINARY: [&str; 34] = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "icns", "jar", "aar", "apk", "aab",
        "dex", "class", "so", "a", "o", "dll", "dylib", "exe", "zip", "gz", "7z", "rar", "ttf",
        "otf", "woff", "woff2", "mp3", "mp4", "ogg", "wav", "pdf", "keystore",
    ];
    BINARY.contains(&extension(path).as_str())
}

/// Finds the text as it is, only without regard to the case of letters.
pub fn pattern(query: &str) -> Option<Regex> {
    let query = query.trim();
    let mut builder = RegexBuilder::new(&regex::escape(query));
    builder.case_insensitive(true).build().ok()
}

/// Lines with a match, at most `limit`.
pub fn lines(path: &str, text: &str, pattern: &Regex, limit: usize) -> Vec<TextHit> {
    let mut hits: Vec<TextHit> = Vec::new();
    let (mut number, mut counted) = (0, 0);
    let mut matches = pattern.find_iter(text).peekable();
    while let Some(found) = matches.next() {
        if hits.len() >= limit {
            break;
        }
        number += text[counted..found.start()].matches('\n').count();
        counted = found.start();
        let start = text[..found.start()].rfind('\n').map_or(0, |i| i + 1);
        let end = text[found.end()..].find('\n');
        let end = end.map_or(text.len(), |i| found.end() + i);
        let line = &text[start..end];
        let more = std::iter::from_fn(|| matches.next_if(|more| more.start() < end));
        let inside: Vec<_> = std::iter::once(found)
            .chain(more)
            .map(|found| found.start() - start..found.end() - start)
            .collect();
        let chars = |range: &Range<usize>| line[range.clone()].chars().count();
        let before = chars(&(0..inside[0].start));
        let place = before..before + chars(&inside[0]);
        let (snippet, marks) = snippet(line, &inside);
        hits.push(TextHit {
            path: path.into(),
            line: number,
            place,
            snippet,
            marks,
        });
    }
    hits
}

fn snippet(line: &str, inside: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let first = &inside[0];
    // Never past the match itself, which may be all spaces.
    let indent = (line.len() - line.trim_start().len()).min(first.start);
    let before = &line[indent..first.start];
    let skip = before.chars().count().saturating_sub(BEFORE * 2);
    let cut = if skip == 0 { 0 } else { skip + BEFORE };
    let from = indent + before.char_indices().nth(cut).map_or(0, |(at, _)| at);
    let shown = line[from..].trim_end();
    let to = shown.char_indices().nth(MAX_SNIPPET);
    let to = from + to.map_or(shown.len(), |(at, _)| at);
    let dots = if from > indent { "…" } else { "" };
    let marks = inside.iter().filter(|mark| mark.start < to).map(|mark| {
        let place = |at: usize| at.min(to) - from + dots.len();
        place(mark.start)..place(mark.end)
    });
    (format!("{dots}{}", &line[from..to]), marks.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(files: &[&str], query: &str) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
        let (hits, total) = names(&files, query, 10);
        assert_eq!(hits.len(), total.min(10));
        let marked = |hit: NameHit| {
            let mut text = hit.path.clone();
            for mark in hit.marks.iter().rev() {
                text.insert(mark.end, ']');
                text.insert(mark.start, '[');
            }
            text
        };
        hits.into_iter().map(marked).collect()
    }

    #[test]
    fn finds_names() {
        let files = [
            "app/main/Domain.kt",
            "app/MainActivity.kt",
            "main/Other.kt",
            "app/Main.kt",
            "res/activity_main.xml",
        ];
        let expected = [
            "app/[Main].kt",
            "app/[Main]Activity.kt",
            "res/activity_[main].xml",
            "app/main/Do[main].kt",
            "[main]/Other.kt",
        ];
        assert_eq!(found(&files, "main"), expected);
        assert_eq!(found(&files, "MA"), found(&files, "ma"));
        assert_eq!(found(&files, "mact"), ["app/[M]ain[Act]ivity.kt"]);
        assert_eq!(found(&files, "am"), ["res/[a]ctivity_[m]ain.xml"]);
        assert_eq!(found(&files, "app other"), [""; 0]);
        assert_eq!(found(&files, "main oth"), ["[main]/[Oth]er.kt"]);
        assert_eq!(found(&files, "main/oth"), ["[main/Oth]er.kt"]);
        assert_eq!(found(&["дом/Экран.kt"], "эк"), ["дом/[Эк]ран.kt"]);
        assert!(found(&files, " ").is_empty());
        // Has to give up on the first way to match.
        assert_eq!(found(&["AbAcd.kt"], "acd"), ["Ab[Acd].kt"]);
        let long = "aA".repeat(60);
        assert!(found(&[&long], &format!("{}b", "a".repeat(40))).is_empty());
    }

    #[test]
    fn finds_lines() {
        let text = "one\n    val Name = name(\"имя\")\r\n\nИМЯ";
        let hits = lines("a.kt", text, &pattern(" name ").unwrap(), 9);
        assert_eq!(
            (hits.len(), hits[0].line, hits[0].place.clone()),
            (1, 1, 8..12)
        );
        assert_eq!(hits[0].snippet, "val Name = name(\"имя\")");
        assert_eq!(hits[0].marks, [4..8, 11..15]);
        let hits = lines("a.kt", text, &pattern("имя").unwrap(), 9);
        let places: Vec<_> = hits.iter().map(|h| (h.line, h.place.clone())).collect();
        assert_eq!(places, [(1, 21..24), (3, 0..3)]);
        assert_eq!(lines("a.kt", text, &pattern("имя").unwrap(), 1).len(), 1);
        // Signs that mean something in patterns are only signs.
        assert!(lines("a.kt", text, &pattern("n.me").unwrap(), 9).is_empty());
    }

    #[test]
    fn shortens_long_lines() {
        let line = format!("{}слово{}", "я ".repeat(500), " z".repeat(500));
        let hit = &lines("a", &line, &pattern("слово").unwrap(), 9)[0];
        assert_eq!(&hit.snippet[hit.marks[0].clone()], "слово");
        assert!(hit.snippet.starts_with('…') && hit.snippet.chars().count() <= MAX_SNIPPET + 1);
        assert_eq!(hit.place, 1000..1005);
    }

    #[test]
    fn reads_a_line_number() {
        assert_eq!(split_line("Main.kt:42"), ("Main.kt", Some(41)));
        assert_eq!(split_line("Main.kt:"), ("Main.kt:", None));
        assert_eq!(split_line(":42"), (":42", None));
    }
}
