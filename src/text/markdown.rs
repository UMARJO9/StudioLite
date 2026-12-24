//! A small Markdown parser for chat answers. Covers what they actually use: headings, lists,
//! tables, fenced and inline code, bold, italics, quotes. Links are shown, not followed.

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
    /// Items of a list; `ordered` ones are numbered from `start`.
    List {
        ordered: bool,
        /// The number written at the first item: steps may go on after a block of code.
        start: usize,
        items: Vec<Inline>,
    },
    Code {
        language: String,
        document: Document,
    },
    Quote(Inline),
    Table(Table),
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Center,
    Right,
}

/// Every row has as many cells as there are columns.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub columns: Vec<Side>,
    pub header: Vec<Inline>,
    pub rows: Vec<Vec<Inline>>,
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

/// The language of a line that opens a block of code. What follows the language, such as
/// a file name, is left out.
fn fence(line: &str) -> Option<&str> {
    let label = line.trim().strip_prefix("```")?.trim_start_matches('`');
    // ```code``` in one line is not a block.
    if label.contains('`') {
        return None;
    }
    let valid = |c: char| c.is_alphanumeric() || "_+#.-".contains(c);
    let end = label.trim_start().find(|c| !valid(c));
    let label = label.trim_start();
    Some(&label[..end.unwrap_or(label.len())])
}

fn closes_code(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("```") && line.chars().all(|c| c == '`')
}

/// The text of a list item, and its number if its list is numbered.
fn list_item(line: &str) -> Option<(Option<usize>, &str)> {
    let line = line.trim_start();
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let marker = if digits > 0 { digits } else { 0 };
    let expected: &[char] = if digits > 0 {
        &['.', ')']
    } else {
        &['-', '*', '+']
    };
    let rest = line[marker..].strip_prefix(expected)?;
    let number = (digits > 0).then(|| line[..digits].parse().unwrap_or(1));
    rest.starts_with(char::is_whitespace)
        .then(|| (number, rest.trim_start()))
}

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next().filter(|c| "-*_".contains(*c)) else {
        return false;
    };
    let rest: Vec<char> = marks.collect();
    rest.len() >= 2 && rest.iter().all(|c| *c == first)
}

/// The cells of a table row; `\\|` is a bar inside a cell. None if the line has no bars.
fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    let mut cells = vec![String::new()];
    let mut chars = line.strip_prefix('|').unwrap_or(line).chars().peekable();
    let mut bars = line.starts_with('|');
    let mut ended = false;
    while let Some(c) = chars.next() {
        ended = c == '|';
        if ended {
            bars = true;
            cells.push(String::new());
        } else if let Some(cell) = cells.last_mut() {
            if c == '\\' && chars.next_if_eq(&'|').is_some() {
                cell.push('|');
            } else {
                cell.push(c);
            }
        }
    }
    if ended {
        cells.pop();
    }
    bars.then_some(cells)
}

/// The line below a table's header, such as `|:--|--:|`.
fn column_sides(line: &str) -> Option<Vec<Side>> {
    let side = |cell: String| {
        let cell = cell.trim();
        let dashes = cell.strip_prefix(':').unwrap_or(cell);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        let valid = !dashes.is_empty() && dashes.chars().all(|c| c == '-');
        valid.then_some(match (cell.starts_with(':'), cell.ends_with(':')) {
            (true, true) => Side::Center,
            (false, true) => Side::Right,
            _ => Side::Left,
        })
    };
    cells(line)?.into_iter().map(side).collect()
}

fn table_row(cells: Vec<String>, columns: usize) -> Vec<Inline> {
    let cell = |cell: &String| parse_inline(&cell.trim().replace("<br>", "\n"));
    let mut row: Vec<Inline> = cells.iter().map(cell).collect();
    row.resize(columns, Inline::new());
    row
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

    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(language) = fence(line) {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            let code: Vec<&str> = lines.by_ref().take_while(|l| !closes_code(l)).collect();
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
        if let Some(header) = cells(line)
            && let Some(columns) = lines.peek().and_then(|next| column_sides(next))
            && header.len() == columns.len()
        {
            flush(&mut blocks, &mut paragraph);
            in_list = false;
            lines.next();
            let mut rows = Vec::new();
            while let Some(row) = lines.peek().and_then(|line| cells(line)) {
                rows.push(table_row(row, columns.len()));
                lines.next();
            }
            blocks.push(Block::Table(Table {
                header: table_row(header, columns.len()),
                columns,
                rows,
            }));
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
        if let Some((number, text)) = list_item(line) {
            let numbered = number.is_some();
            flush(&mut blocks, &mut paragraph);
            let item = parse_inline(text);
            match blocks.last_mut() {
                Some(Block::List { ordered, items, .. }) if in_list && *ordered == numbered => {
                    items.push(item);
                }
                _ => blocks.push(Block::List {
                    ordered: numbered,
                    start: number.unwrap_or(1),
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
                ..
            },
            Block::List {
                ordered: true,
                items: numbered,
                ..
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
    fn parses_tables() {
        let source = "Итог:\n| Файл | Строк |\n|:-:|--:|\n| `a\\|b` | 1 | лишнее |\n| c |\nконец";
        let [
            Block::Paragraph(_),
            Block::Table(table),
            Block::Paragraph(_),
        ] = &parse(source)[..]
        else {
            panic!("{:?}", parse(source))
        };
        assert_eq!(table.columns, [Side::Center, Side::Right]);
        let row = |row: &Vec<Inline>| row.iter().map(show).collect::<Vec<_>>();
        assert_eq!(row(&table.header), ["Файл", "Строк"]);
        assert_eq!(row(&table.rows[0]), ["<Code:a|b>", "1"]);
        assert_eq!(row(&table.rows[1]), ["c", ""]);
        // Without bars at the ends, and without any rows yet.
        let table = parse("a | b\n--- | ---");
        assert!(
            matches!(&table[..], [Block::Table(t)] if t.columns.len() == 2 && t.rows.is_empty())
        );
    }

    #[test]
    fn bars_alone_do_not_make_a_table() {
        for text in ["a | b", "a || b\nc", "a | b\n---", "a\n|---|---|", "|"] {
            let blocks = parse(text);
            assert!(
                !blocks.iter().any(|b| matches!(b, Block::Table(_))),
                "{text}"
            );
        }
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

    #[test]
    fn steps_keep_their_numbers_and_code_its_borders() {
        let source = "1. раз\n\n```kotlin:app/Main.kt\n# не заголовок\n````\n\n2. два\n3. три\n\n\
                      ```x``` в строке";
        let blocks = parse(source);
        let starts: Vec<_> = blocks
            .iter()
            .map(|block| match block {
                Block::List { start, items, .. } => format!("list {start} {}", items.len()),
                Block::Code { language, document } => format!("{language}: {}", document.text),
                Block::Paragraph(_) => "text".into(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            starts,
            ["list 1 1", "kotlin: # не заголовок", "list 2 2", "text"]
        );
    }
}
