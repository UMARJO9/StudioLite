//! A small Markdown parser for chat answers. Covers what they actually use: headings, lists,
//! fenced and inline code, bold, italics, quotes. Links are shown, not followed.

use super::highlight::Document;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    #[default]
    Plain,
    Bold,
    Italic,
    Code,
    Link,
}

pub type Inline = Vec<(Style, String)>;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(Inline),
    /// Items of a list; `ordered` ones are numbered from 1.
    List {
        ordered: bool,
        items: Vec<Inline>,
    },
    Code {
        language: String,
        document: Document,
    },
    Quote(Inline),
    Rule,
}

/// Position right after `marker` closes a span opened at the start of `rest`, if it does.
fn closing(rest: &str, marker: &str) -> Option<usize> {
    let end = rest.find(marker)?;
    let inner = &rest[..end];
    (!inner.is_empty() && !inner.contains('\n')).then_some(end)
}

/// One styled span at the very start of `rest`: its style, content and total length.
fn span(rest: &str, before: Option<char>) -> Option<(Style, &str, usize)> {
    if let Some(body) = rest.strip_prefix('`') {
        let end = closing(body, "`")?;
        return Some((Style::Code, &body[..end], end + 2));
    }
    if let Some(body) = rest.strip_prefix("**") {
        let end = closing(body, "**")?;
        return (!body[..end].contains('*')).then_some((Style::Bold, &body[..end], end + 4));
    }
    if let Some(body) = rest.strip_prefix('*') {
        let end = closing(body, "*")?;
        let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after = body[end + 1..].chars().next();
        let opens = !is_word(before) && !body.starts_with(char::is_whitespace);
        return (opens && !is_word(after)).then_some((Style::Italic, &body[..end], end + 2));
    }
    if let Some(body) = rest.strip_prefix('[') {
        let end = closing(body, "](")?;
        let address = &body[end + 2..];
        let close = address.find(')')?;
        let valid = close > 0 && !address[..close].contains(char::is_whitespace);
        return (valid && !body[..end].contains(']')).then_some((
            Style::Link,
            &body[..end],
            end + close + 4,
        ));
    }
    None
}

pub fn parse_inline(text: &str) -> Inline {
    let mut result = Inline::new();
    let mut plain = String::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        match span(&text[at..], text[..at].chars().next_back()) {
            Some((style, content, length)) => {
                if !plain.is_empty() {
                    result.push((Style::Plain, std::mem::take(&mut plain)));
                }
                result.push((style, content.to_string()));
                at += length;
            }
            // `**` that opens nothing is text; its second star must not open italics.
            None if text[at..].starts_with("**") => {
                plain.push_str("**");
                at += 2;
            }
            None => {
                plain.push(c);
                at += c.len_utf8();
            }
        }
    }
    if !plain.is_empty() {
        result.push((Style::Plain, plain));
    }
    result
}

fn fence(line: &str) -> Option<&str> {
    let label = line.trim().strip_prefix("```")?.trim();
    let valid = |c: char| c.is_alphanumeric() || "_+#.-".contains(c);
    label.chars().all(valid).then_some(label)
}

/// The text of a list item, and whether its list is numbered.
fn list_item(line: &str) -> Option<(bool, &str)> {
    let line = line.trim_start();
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let marker = if digits > 0 { digits } else { 0 };
    let expected: &[char] = if digits > 0 {
        &['.', ')']
    } else {
        &['-', '*', '+']
    };
    let rest = line[marker..].strip_prefix(expected)?;
    rest.starts_with(char::is_whitespace)
        .then(|| (digits > 0, rest.trim_start()))
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next().filter(|c| "-*_".contains(*c)) else {
        return false;
    };
    let rest: Vec<char> = marks.collect();
    rest.len() >= 2 && rest.iter().all(|c| *c == first)
}

pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut paragraph = String::new();
    // Whether the last block is a list that may still get more items.
    let mut in_list = false;

    fn flush(blocks: &mut Vec<Block>, paragraph: &mut String) {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(parse_inline(paragraph)));
            paragraph.clear();
        }
    }

    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if let Some(language) = fence(line) {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            let code: Vec<&str> = lines.by_ref().take_while(|l| l.trim() != "```").collect();
            let document = Document::new(language, &code.join("\n"));
            blocks.push(Block::Code {
                language: language.into(),
                document,
            });
            continue;
        }
        if line.trim().is_empty() {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            continue;
        }
        let hashes = line.len() - line.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace) {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            blocks.push(Block::Heading(parse_inline(line[hashes..].trim())));
            continue;
        }
        if is_rule(line) {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            blocks.push(Block::Rule);
            continue;
        }
        if let Some((numbered, text)) = list_item(line) {
            flush(&mut blocks, &mut paragraph);
            let item = parse_inline(text);
            match blocks.last_mut() {
                Some(Block::List { ordered, items }) if in_list && *ordered == numbered => {
                    items.push(item);
                }
                _ => blocks.push(Block::List {
                    ordered: numbered,
                    items: vec![item],
                }),
            }
            in_list = true;
            continue;
        }
        if let Some(text) = line.strip_prefix('>') {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            blocks.push(Block::Quote(parse_inline(text.trim_start())));
            continue;
        }
        // Indented continuation of a list item stays with that item.
        if in_list
            && line.starts_with("  ")
            && let Some(Block::List { items, .. }) = blocks.last_mut()
            && let Some(item) = items.last_mut()
        {
            item.push((Style::Plain, "\n".into()));
            item.extend(parse_inline(line.trim()));
            continue;
        }
        in_list = false;
        if !paragraph.is_empty() {
            paragraph.push('\n');
        }
        paragraph.push_str(line);
    }
    flush(&mut blocks, &mut paragraph);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spans written as `<style:text>`, plain text as is.
    fn show(inline: &Inline) -> String {
        inline
            .iter()
            .map(|(style, text)| match style {
                Style::Plain => text.clone(),
                other => format!("<{other:?}:{text}>"),
            })
            .collect()
    }

    fn inline(text: &str) -> String {
        show(&parse_inline(text))
    }

    #[test]
    fn parses_inline_styles() {
        assert_eq!(
            inline("Это **важно** и *курсив*, см. `Main.kt`."),
            "Это <Bold:важно> и <Italic:курсив>, см. <Code:Main.kt>."
        );
        assert_eq!(inline("[файл](src/Main.kt)!"), "<Link:файл>!");
        assert_eq!(inline("`**a**`"), "<Code:**a**>");
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for text in [
            "2 * 3 * 4",
            "snake_case_name",
            "a*b*c",
            "** x",
            "[x] (y)",
            "[a](b c)",
            "`",
            "*",
        ] {
            assert_eq!(inline(text), text);
        }
        assert_eq!(
            inline("`a * b * c` and 2 * 3 * 4"),
            "<Code:a * b * c> and 2 * 3 * 4"
        );
    }

    #[test]
    fn parses_blocks() {
        let blocks = parse("# Итог\n> цитата\n---\nодин\r\nдва\n\nтри");
        let text = |s: &str| vec![(Style::Plain, s.to_string())];
        assert_eq!(
            blocks,
            [
                Block::Heading(text("Итог")),
                Block::Quote(text("цитата")),
                Block::Rule,
                Block::Paragraph(text("один\nдва")),
                Block::Paragraph(text("три")),
            ]
        );
    }

    #[test]
    fn parses_lists_and_their_continuations() {
        let blocks = parse("- один\n- два\n  продолжение\n1. раз\n2) два\nтекст");
        let [
            Block::List {
                ordered: false,
                items,
            },
            Block::List {
                ordered: true,
                items: numbered,
            },
            Block::Paragraph(_),
        ] = &blocks[..]
        else {
            panic!("{blocks:?}")
        };
        assert_eq!(
            items.iter().map(show).collect::<Vec<_>>(),
            ["один", "два\nпродолжение"]
        );
        assert_eq!(numbered.len(), 2);
    }

    #[test]
    fn keeps_code_untouched_and_closes_an_open_fence() {
        let code = |language: &str, text: &str| Block::Code {
            language: language.into(),
            document: Document::new(language, text),
        };
        assert_eq!(
            parse("```kotlin\nval a = **1**\n\n# x\n```\n"),
            [code("kotlin", "val a = **1**\n\n# x")]
        );
        assert_eq!(parse("```\nabc"), [code("", "abc")]);
    }
}
