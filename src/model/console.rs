//! Output of the running or last task.

use std::collections::VecDeque;

use crate::backend::process::OutLine;
use crate::text::console_level::{Level, classify};

pub const MAX_LINES: usize = 10_000;
/// A single minified line can be megabytes long; laying it out would freeze the view.
const MAX_LINE_CHARS: usize = 4000;

pub struct ConsoleLine {
    pub text: String,
    pub level: Level,
}

#[derive(Default)]
pub struct Console {
    pub lines: VecDeque<ConsoleLine>,
    /// Length of the longest line so far, in characters.
    pub longest_line: usize,
    /// How many old lines have been dropped from the start.
    pub dropped: usize,
}

impl Console {
    pub fn append(&mut self, lines: Vec<OutLine>) {
        for line in lines {
            let level = classify(line.stream, &line.text);
            self.push(line.text, level);
        }
    }

    /// A line from StudioLite itself.
    pub fn push(&mut self, mut text: String, level: Level) {
        if let Some((cut, _)) = text.char_indices().nth(MAX_LINE_CHARS) {
            text.truncate(cut);
            text.push_str(" …");
        }
        self.longest_line = self.longest_line.max(text.chars().count());
        self.lines.push_back(ConsoleLine { text, level });
        if self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
