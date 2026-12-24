//! Syntax highlighting for the read-only file viewer and code blocks in chats.
//!
//! One scanner with a table per language instead of full grammars: it knows comments, strings,
//! numbers, keywords, annotations and calls, which is what the eye looks for when reading.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Comment,
    Keyword,
    String,
    Number,
    /// Function names and headings.
    Title,
    /// Annotations and preprocessor lines.
    Meta,
    /// Keys, attributes, variables.
    Property,
    Tag,
}

/// A text split into lines with coloured ranges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub text: String,
    pub lines: Vec<Range<usize>>,
    /// Sorted and not overlapping; text between them has no colour of its own.
    spans: Vec<(Range<usize>, Token)>,
    /// Length of the longest line in characters.
    pub longest_line: usize,
}

/// Above this, highlighting would take noticeably long; the file is shown as plain text.
const MAX_HIGHLIGHT_BYTES: usize = 2 * 1024 * 1024;

impl Document {
    pub fn new(file_name: &str, text: &str) -> Self {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split('\n') {
            lines.push(start..start + line.len());
            start += line.len() + 1;
        }
        let longest_line = lines
            .iter()
            .map(|l| text[l.clone()].chars().count())
            .max()
            .unwrap_or(0);
        let spans = match language_of(file_name) {
            Some(language) if text.len() <= MAX_HIGHLIGHT_BYTES => scan(&text, language),
            _ => Vec::new(),
        };
        Self {
            text,
            lines,
            spans,
            longest_line,
        }
    }

    /// The pieces of a line, in order, covering all of it.
    pub fn pieces(&self, line: usize) -> Vec<(&str, Option<Token>)> {
        let line = self.lines[line].clone();
        let mut at = line.start;
        let mut pieces = Vec::new();
        let first = self
            .spans
            .partition_point(|(span, _)| span.end <= line.start);
        for (span, token) in &self.spans[first..] {
            if span.start >= line.end {
                break;
            }
            let (start, end) = (span.start.max(line.start), span.end.min(line.end));
            if start > at {
                pieces.push((&self.text[at..start], None));
            }
            pieces.push((&self.text[start..end], Some(*token)));
            at = end;
        }
        if at < line.end || pieces.is_empty() {
            pieces.push((&self.text[at..line.end], None));
        }
        pieces
    }
}

enum Language {
    Code(&'static Code),
    /// XML and HTML.
    Markup,
    /// `key = value` or `key: value` lines.
    Pairs {
        comment: &'static [&'static str],
        sections: bool,
    },
    Markdown,
}

struct Code {
    line_comment: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Block comments contain other block comments.
    nested: bool,
    /// Longer delimiters first. `multiline` strings don't end at the end of the line.
    strings: &'static [Quote],
    keywords: &'static str,
    /// `@Name` is an annotation.
    annotations: bool,
    /// A line starting with `#` is a preprocessor directive.
    directives: bool,
    /// `"key":` is a property rather than a string.
    json: bool,
    /// `$name` is a variable.
    variables: bool,
    ignore_case: bool,
}

struct Quote {
    open: &'static str,
    close: &'static str,
    multiline: bool,
    escapes: bool,
}

const fn quote(mark: &'static str, multiline: bool, escapes: bool) -> Quote {
    Quote {
        open: mark,
        close: mark,
        multiline,
        escapes,
    }
}

const PLAIN: Code = Code {
    line_comment: &["//"],
    block_comment: Some(("/*", "*/")),
    nested: false,
    strings: &[quote("\"", false, true), quote("'", false, true)],
    keywords: "",
    annotations: false,
    directives: false,
    json: false,
    variables: false,
    ignore_case: false,
};

const KOTLIN: Code = Code {
    nested: true,
    strings: &[
        quote("\"\"\"", true, false),
        quote("\"", false, true),
        quote("'", false, true),
    ],
    keywords: "abstract actual annotation as break by catch class companion const constructor \
        continue crossinline data delegate do dynamic else enum expect external false final finally \
        for fun get if import in infix init inline inner interface internal is lateinit noinline \
        null object open operator out override package private protected public reified return \
        sealed set super suspend tailrec this throw true try typealias typeof val value var vararg \
        when where while",
    annotations: true,
    ..PLAIN
};

const JAVA: Code = Code {
    strings: &[
        quote("\"\"\"", true, true),
        quote("\"", false, true),
        quote("'", false, true),
    ],
    keywords: "abstract assert boolean break byte case catch char class const continue default do \
        double else enum extends false final finally float for if implements import instanceof int \
        interface long native new null package permits private protected public record return sealed \
        short static strictfp super switch synchronized this throw throws transient true try var \
        void volatile while yield",
    annotations: true,
    ..PLAIN
};

const GROOVY: Code = Code {
    strings: &[
        quote("\"\"\"", true, true),
        quote("'''", true, true),
        quote("\"", false, true),
        quote("'", false, true),
    ],
    keywords: "abstract as assert boolean break byte case catch char class const continue def \
        default do double else enum extends false final finally float for if implements import in \
        instanceof int interface long native new null package private protected public return short \
        static super switch synchronized this throw throws trait true try var void volatile while",
    annotations: true,
    ..PLAIN
};

const JSON: Code = Code {
    keywords: "true false null",
    json: true,
    ..PLAIN
};

const SHELL: Code = Code {
    line_comment: &["#"],
    block_comment: None,
    strings: &[quote("\"", true, true), quote("'", true, false)],
    keywords: "case do done elif else esac exec exit export fi for function if in local read return \
        set shift source then trap unset until while",
    variables: true,
    ..PLAIN
};

const BATCH: Code = Code {
    line_comment: &["REM ", "rem ", "@rem ", "@REM ", "::"],
    block_comment: None,
    strings: &[quote("\"", false, false)],
    keywords: "call cd defined do echo else endlocal errorlevel exist exit for goto if in not off on \
        set setlocal shift",
    ignore_case: true,
    ..PLAIN
};

const CPP: Code = Code {
    keywords: "alignas alignof asm auto bool break case catch char class concept const const_cast \
        constexpr continue decltype default delete do double dynamic_cast else enum explicit export \
        extern false final float for friend goto if inline int long mutable namespace new noexcept \
        nullptr operator override private protected public register reinterpret_cast requires return \
        short signed sizeof static static_assert static_cast struct switch template this throw true \
        try typedef typeid typename union unsigned using virtual void volatile while",
    directives: true,
    ..PLAIN
};

const SCRIPT: Code = Code {
    strings: &[
        quote("\"", false, true),
        quote("'", false, true),
        quote("`", true, true),
    ],
    keywords: "abstract any as async await boolean break case catch class const continue debugger \
        declare default delete do else enum export extends false finally for from function get if \
        implements import in instanceof interface let namespace never new null number of private \
        protected public readonly return set static string super switch this throw true try type \
        typeof undefined unknown var void while with yield",
    annotations: true,
    ..PLAIN
};

const PYTHON: Code = Code {
    line_comment: &["#"],
    block_comment: None,
    strings: &[
        quote("\"\"\"", true, true),
        quote("'''", true, true),
        quote("\"", false, true),
        quote("'", false, true),
    ],
    keywords: "False None True and as assert async await break class continue def del elif else \
        except finally for from global if import in is lambda nonlocal not or pass raise return try \
        while with yield",
    annotations: true,
    ..PLAIN
};

const SQL: Code = Code {
    line_comment: &["--"],
    strings: &[quote("'", true, false), quote("\"", false, false)],
    keywords: "add all alter and as asc between by case check column constraint create cross default \
        delete desc distinct drop else end exists foreign from full group having if in index inner \
        insert into is join key left like limit not null offset on or order outer primary references \
        replace right select set table then trigger union unique update using values view when where \
        with",
    ignore_case: true,
    ..PLAIN
};

const SWIFT: Code = Code {
    nested: true,
    strings: &[quote("\"\"\"", true, true), quote("\"", false, true)],
    keywords: "actor any as associatedtype async await break case catch class continue default defer \
        deinit do else enum extension fallthrough false fileprivate final for func get guard if \
        import in init inout internal is lazy let mutating nil open override private protocol public \
        repeat required rethrows return self Self set some static struct subscript super switch \
        throw throws true try typealias unowned var weak where while",
    annotations: true,
    ..PLAIN
};

const DART: Code = Code {
    strings: &[
        quote("\"\"\"", true, true),
        quote("'''", true, true),
        quote("\"", false, true),
        quote("'", false, true),
    ],
    keywords: "abstract as assert async await base break case catch class const continue covariant \
        default deferred do dynamic else enum export extends extension external factory false final \
        finally for get hide if implements import in interface is late library mixin new null on \
        operator part required rethrow return sealed set show static super switch sync this throw \
        true try typedef var void when while with yield",
    annotations: true,
    ..PLAIN
};

const RUST: Code = Code {
    nested: true,
    // No single quotes: they also start lifetimes.
    strings: &[quote("\"", true, true)],
    keywords: "as async await break const continue crate dyn else enum extern false fn for if impl in \
        let loop match mod move mut pub ref return self Self static struct super trait true type \
        union unsafe use where while",
    ..PLAIN
};

const CSS: Code = Code {
    line_comment: &[],
    keywords: "important",
    annotations: true,
    ..PLAIN
};

fn language_of(file_name: &str) -> Option<Language> {
    let lower = file_name.to_lowercase();
    let extension = lower
        .rsplit_once('.')
        .map_or(lower.as_str(), |(_, extension)| extension);
    Some(match extension {
        "kt" | "kts" | "kotlin" => Language::Code(&KOTLIN),
        "java" => Language::Code(&JAVA),
        "gradle" | "groovy" => Language::Code(&GROOVY),
        "json" => Language::Code(&JSON),
        "sh" | "bash" | "zsh" | "shell" | "gradlew" | "txt" if extension != "txt" => {
            Language::Code(&SHELL)
        }
        "txt" if lower == "cmakelists.txt" => Language::Code(&SHELL),
        "bat" | "cmd" => Language::Code(&BATCH),
        "c" | "h" | "cc" | "cpp" | "hpp" => Language::Code(&CPP),
        "js" | "mjs" | "jsx" | "ts" | "tsx" | "javascript" | "typescript" => {
            Language::Code(&SCRIPT)
        }
        "py" | "python" => Language::Code(&PYTHON),
        "sql" => Language::Code(&SQL),
        "swift" => Language::Code(&SWIFT),
        "dart" => Language::Code(&DART),
        "rs" | "rust" => Language::Code(&RUST),
        "css" => Language::Code(&CSS),
        "xml" | "html" | "svg" => Language::Markup,
        "properties" | "pro" => Language::Pairs {
            comment: &["#", "!"],
            sections: false,
        },
        "yml" | "yaml" => Language::Pairs {
            comment: &["#"],
            sections: false,
        },
        "toml" | "ini" | "cfg" | "editorconfig" => Language::Pairs {
            comment: &["#", ";"],
            sections: true,
        },
        "md" | "markdown" => Language::Markdown,
        _ => return None,
    })
}

fn scan(text: &str, language: Language) -> Vec<(Range<usize>, Token)> {
    match language {
        Language::Code(code) => scan_code(text, code),
        Language::Markup => scan_markup(text),
        Language::Pairs { comment, sections } => scan_pairs(text, comment, sections),
        Language::Markdown => scan_markdown(text),
    }
}

/// End of the string whose content starts at `from`.
fn string_end(text: &str, from: usize, quote: &Quote) -> usize {
    let mut at = from;
    while let Some(c) = text[at..].chars().next() {
        if text[at..].starts_with(quote.close) {
            return at + quote.close.len();
        }
        if c == '\n' && !quote.multiline {
            return at;
        }
        at += c.len_utf8();
        if c == '\\' && quote.escapes {
            // A line break stays outside: it still ends a single-line string.
            at += text[at..]
                .chars()
                .next()
                .filter(|c| *c != '\n')
                .map_or(0, char::len_utf8);
        }
    }
    at
}

fn comment_end(text: &str, from: usize, open: &str, close: &str, nested: bool) -> usize {
    let (mut at, mut depth) = (from, 1);
    while at < text.len() {
        if text[at..].starts_with(close) {
            depth -= 1;
            at += close.len();
            if depth == 0 {
                return at;
            }
        } else if nested && text[at..].starts_with(open) {
            depth += 1;
            at += open.len();
        } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    text.len()
}

fn line_end(text: &str, from: usize) -> usize {
    text[from..].find('\n').map_or(text.len(), |i| from + i)
}

fn word_end(text: &str, from: usize) -> usize {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text[from..]
        .find(|c| !word(c))
        .map_or(text.len(), |i| from + i)
}

fn scan_code(text: &str, code: &Code) -> Vec<(Range<usize>, Token)> {
    let keywords: std::collections::HashSet<&str> = code.keywords.split_whitespace().collect();
    let mut spans = Vec::new();
    let mut at = 0;
    let mut line_start = true;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let was_line_start = line_start;
        line_start = c == '\n' || (line_start && c.is_whitespace());
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }

        let found = if code.line_comment.iter().any(|mark| rest.starts_with(mark))
            // `#` inside a shell word (`$#`, `a#b`) is not a comment.
            && (code.line_comment != ["#"] || !text[..at].ends_with(|c: char| !c.is_whitespace() && c != ';'))
        {
            Some((line_end(text, at), Token::Comment))
        } else if let Some((open, close)) = code
            .block_comment
            .filter(|(open, _)| rest.starts_with(open))
        {
            Some((
                comment_end(text, at + open.len(), open, close, code.nested),
                Token::Comment,
            ))
        } else if let Some(quote) = code
            .strings
            .iter()
            .find(|quote| rest.starts_with(quote.open))
        {
            let end = string_end(text, at + quote.open.len(), quote);
            let is_key = code.json && text[end..].trim_start().starts_with(':');
            Some((
                end,
                if is_key {
                    Token::Property
                } else {
                    Token::String
                },
            ))
        } else if code.directives && c == '#' && was_line_start {
            Some((word_end(text, at + 1), Token::Meta))
        } else if code.annotations && c == '@' {
            let end = word_end(text, at + 1);
            (end > at + 1).then_some((end, Token::Meta))
        } else if code.variables && c == '$' {
            let end = if rest.starts_with("${") {
                rest.find(['}', '\n']).map_or(text.len(), |i| at + i + 1)
            } else {
                word_end(text, at + 1)
            };
            (end > at + 1).then_some((end, Token::Property))
        } else if c.is_ascii_digit() {
            let number = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
            let mut end = rest.find(|c| !number(c)).map_or(text.len(), |i| at + i);
            // `1..5` and `1.dp`: the dot belongs to what follows.
            if let Some(dot) = text[at..end].find('.')
                && !text[at + dot + 1..end].starts_with(|c: char| c.is_ascii_digit())
            {
                end = at + dot;
            }
            Some((end, Token::Number))
        } else if c.is_alphabetic() || c == '_' {
            let end = word_end(text, at);
            let word = &text[at..end];
            let is_keyword = if code.ignore_case {
                keywords.contains(word.to_lowercase().as_str())
            } else {
                keywords.contains(word)
            };
            let token = if is_keyword && !text[..at].ends_with('.') {
                Some(Token::Keyword)
            } else if text[end..].starts_with('(') {
                Some(Token::Title)
            } else {
                None
            };
            match token {
                Some(token) => Some((end, token)),
                None => {
                    at = end;
                    continue;
                }
            }
        } else {
            None
        };

        match found {
            Some((end, token)) => {
                spans.push((at..end, token));
                at = end;
            }
            None => at += c.len_utf8(),
        }
    }
    spans
}

fn scan_markup(text: &str) -> Vec<(Range<usize>, Token)> {
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('<').map(|i| at + i) {
        if text[open..].starts_with("<!--") {
            at = comment_end(text, open + 4, "<!--", "-->", false);
            spans.push((open..at, Token::Comment));
            continue;
        }
        if text[open..].starts_with("<![CDATA[") {
            at = comment_end(text, open + 9, "<![CDATA[", "]]>", false);
            continue;
        }
        // Name with its brackets, then attributes up to the closing bracket.
        let name = text[open..].find(|c: char| c.is_whitespace() || c == '>');
        at = name.map_or(text.len(), |i| open + i);
        spans.push((open..at, Token::Tag));
        while let Some(c) = text[at..].chars().next() {
            let start = at;
            at += c.len_utf8();
            match c {
                '>' => {
                    spans.push((start..at, Token::Tag));
                    break;
                }
                '<' => {
                    at = start;
                    break;
                }
                '"' | '\'' => {
                    at = text[at..].find(c).map_or(text.len(), |i| at + i + 1);
                    spans.push((start..at, Token::String));
                }
                '/' | '?' => spans.push((start..at, Token::Tag)),
                c if c.is_alphabetic() => {
                    let end = |c: char| c.is_whitespace() || "=>/\"'<".contains(c);
                    at = text[start..].find(end).map_or(text.len(), |i| start + i);
                    spans.push((start..at, Token::Property));
                }
                _ => {}
            }
        }
    }
    spans
}

fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_inclusive('\n').scan(0, |start, line| {
        let at = *start;
        *start += line.len();
        Some((at, line.trim_end_matches('\n')))
    })
}

fn scan_pairs(text: &str, comment: &[&str], sections: bool) -> Vec<(Range<usize>, Token)> {
    let mut spans = Vec::new();
    for (start, line) in lines(text) {
        let indent = line.len() - line.trim_start().len();
        let content = line.trim();
        let (from, to) = (start + indent, start + indent + content.len());
        if comment.iter().any(|mark| content.starts_with(mark)) {
            spans.push((from..to, Token::Comment));
            continue;
        }
        if sections && content.starts_with('[') {
            spans.push((from..to, Token::Title));
            continue;
        }
        // `key: value` needs the space in YAML; `a:b` there is a plain value.
        let equals = content.find('=');
        let colon = content
            .find(": ")
            .or_else(|| content.ends_with(':').then(|| content.len() - 1));
        let mut value = 0;
        if let Some(end) = [equals, colon].into_iter().flatten().min() {
            let key = if content.starts_with("- ") { 2 } else { 0 };
            if key < end && !content[key..].starts_with(['"', '\'']) {
                spans.push((from + key..from + end, Token::Property));
            }
            value = end + 1;
        }
        // Strings, numbers and a trailing comment in the value.
        let code = Code {
            line_comment: &["#"],
            block_comment: None,
            keywords: "true false null",
            ..PLAIN
        };
        let base = from + value.min(content.len());
        for (span, token) in scan_code(&text[base..to], &code) {
            if token != Token::Title && (token != Token::Comment || comment.contains(&"#")) {
                spans.push((base + span.start..base + span.end, token));
            }
        }
    }
    spans
}

fn scan_markdown(text: &str) -> Vec<(Range<usize>, Token)> {
    let mut spans = Vec::new();
    let mut in_code = false;
    for (start, line) in lines(text) {
        let whole = start..start + line.len();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            spans.push((whole, Token::Meta));
        } else if in_code {
            spans.push((whole, Token::String));
        } else if trimmed.starts_with('#') {
            spans.push((whole, Token::Title));
        } else if trimmed.starts_with('>') {
            spans.push((whole, Token::Comment));
        } else {
            let mut at = 0;
            while let Some(open) = line[at..].find('`').map(|i| at + i) {
                let Some(close) = line[open + 1..].find('`').map(|i| open + i + 2) else {
                    break;
                };
                spans.push((start + open..start + close, Token::String));
                at = close;
            }
        }
    }
    spans.retain(|(span, _)| !span.is_empty());
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Coloured pieces of every line as `Token(text)`.
    fn show(name: &str, text: &str) -> Vec<String> {
        let document = Document::new(name, text);
        (0..document.lines.len())
            .map(|i| {
                let pieces = document.pieces(i);
                let joined: String = pieces.iter().map(|(text, _)| *text).collect();
                assert_eq!(joined, &document.text[document.lines[i].clone()]);
                let coloured = pieces
                    .iter()
                    .filter_map(|(text, token)| Some(format!("{:?}({text})", (*token)?)));
                coloured.collect::<Vec<_>>().join(" ")
            })
            .collect()
    }

    #[test]
    fn highlights_kotlin() {
        assert_eq!(
            show(
                "Main.kt",
                "@Test fun go(x: Int) = \"a\\\"b\" // c\n/* one\n/* two */ x */ val y = 1..5\n\"\"\"raw\n\"q\" \"\"\" + 2.dp"
            ),
            [
                "Meta(@Test) Keyword(fun) Title(go) String(\"a\\\"b\") Comment(// c)",
                "Comment(/* one)",
                "Comment(/* two */ x */) Keyword(val) Number(1) Number(5)",
                "String(\"\"\"raw)",
                "String(\"q\" \"\"\") Number(2)",
            ]
        );
    }

    #[test]
    fn highlights_xml_json_properties_and_shell() {
        assert_eq!(
            show("a.xml", "<a b=\"1\"/><!-- <c>\n--> text"),
            [
                "Tag(<a) Property(b) String(\"1\") Tag(/) Tag(>) Comment(<!-- <c>)",
                "Comment(-->)"
            ]
        );
        assert_eq!(
            show("a.json", "{\"a\": [\"b\", 1, null]}"),
            ["Property(\"a\") String(\"b\") Number(1) Keyword(null)"]
        );
        assert_eq!(
            show("libs.versions.toml", "[versions]\nagp = \"8.1\" # c"),
            [
                "Title([versions])",
                "Property(agp ) String(\"8.1\") Comment(# c)"
            ]
        );
        assert_eq!(
            show("gradlew", "if [ $# -gt 0 ]; then # c"),
            ["Keyword(if) Number(0) Keyword(then) Comment(# c)"]
        );
    }

    #[test]
    fn leaves_unknown_files_plain() {
        assert_eq!(show("notes.txt", "if (a)\r\n\"b\""), ["", ""]);
        assert_eq!(Document::new("a", "x\r\nyyy").longest_line, 3);
    }

    /// Whatever the input, scanning must end and produce sorted ranges on character borders.
    #[test]
    fn survives_broken_input() {
        let samples = [
            "\"",
            "'",
            "/*",
            "<",
            "<a",
            "<a \"",
            "<!--",
            "@",
            "$",
            "${",
            "\\",
            "\"\\",
            "```",
            "`",
            "[",
            "=",
            ": ",
            "\"\"\"я",
            "\"я\\",
            "1.",
            "0x",
            "#",
            "- ",
            "é@ю$ж\"щ\\ю\n/*ф",
            "\"a\\\nb\"",
        ];
        let names = [
            "a.kt", "a.java", "a.xml", "a.json", "a.sh", "a.bat", "a.yml", "a.toml", "a.md",
            "a.py", "a.rs", "a.c",
        ];
        for name in names {
            for a in samples {
                for b in samples {
                    let text = format!("{a}{b}\n{b} {a}");
                    let document = Document::new(name, &text);
                    let mut end = 0;
                    for (span, _) in &document.spans {
                        assert!(
                            span.start >= end && span.end > span.start,
                            "{name} {text:?} {:?}",
                            document.spans
                        );
                        end = span.end;
                    }
                    show(name, &text);
                }
            }
        }
    }
}
