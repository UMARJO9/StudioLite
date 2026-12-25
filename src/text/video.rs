//! Pieces of showing the device's screen that need neither the device nor the decoder:
//! cutting the stream into pictures, turning a picture into colours, and what is said to
//! the device when the user clicks and types.

/// Takes the complete access units out of what has arrived so far. The last one is left in
/// `buffer`: its end is known only once the next one begins, or once nothing more comes
/// (then `rest` is called). `split` cuts a stream into access units.
pub fn complete_units(buffer: &mut Vec<u8>, split: impl Fn(&[u8]) -> Vec<&[u8]>) -> Vec<Vec<u8>> {
    let units = split(buffer);
    let Some((last, complete)) = units.split_last() else {
        return Vec::new();
    };
    let complete: Vec<Vec<u8>> = complete.iter().map(|unit| unit.to_vec()).collect();
    // Where the unfinished one begins.
    let kept = last.as_ptr() as usize - buffer.as_ptr() as usize;
    buffer.drain(..kept.min(buffer.len()));
    complete
}

/// A picture as the decoder gives it, turned into red, green, blue and opacity for every
/// point. `y` has `width * height` values, `u` and `v` a quarter of that each.
pub fn rgba(width: usize, height: usize, y: &[u8], u: &[u8], v: &[u8]) -> Vec<u8> {
    let chroma_width = width.div_ceil(2);
    let mut pixels = vec![255; width * height * 4];
    for (row, line) in pixels.chunks_exact_mut(width * 4).enumerate() {
        let lumas = &y[row * width..(row + 1) * width];
        let chroma = (row / 2) * chroma_width;
        for (column, (pixel, luma)) in line.chunks_exact_mut(4).zip(lumas).enumerate() {
            // Whole numbers, a thousand times the factors of BT.601 for video levels.
            let c = (i32::from(*luma) - 16) * 1164;
            let d = i32::from(u[chroma + column / 2]) - 128;
            let e = i32::from(v[chroma + column / 2]) - 128;
            let channel = |value: i32| ((value + 500) / 1000).clamp(0, 255) as u8;
            pixel[0] = channel(c + 1596 * e);
            pixel[1] = channel(c - 392 * d - 813 * e);
            pixel[2] = channel(c + 2017 * d);
        }
    }
    pixels
}

/// The size of the video for a screen of this size: no longer than `longest` on its longer
/// side, and with sides that encoders accept.
pub fn fit(screen: (u32, u32), longest: u32) -> (u32, u32) {
    let (width, height) = screen;
    let long = width.max(height).max(1);
    let scale = f64::from(longest.min(long)) / f64::from(long);
    let side = |value: u32| (((f64::from(value) * scale / 8.0).round() as u32) * 8).max(16);
    (side(width), side(height))
}

/// The size of the screen as it is turned now, from `dumpsys window displays` (`cur=1080x2400`)
/// or `wm size` (`Physical size: 1080x2400`, which an override follows).
pub fn screen_size(output: &str) -> Option<(u32, u32)> {
    let size = |text: &str| {
        let end = text.find(|c: char| !c.is_ascii_digit() && c != 'x');
        let (width, height) = text[..end.unwrap_or(text.len())].split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?)).filter(|(w, h)| *w > 0 && *h > 0)
    };
    if let Some((_, rest)) = output.split_once("cur=") {
        return size(rest);
    }
    let mut sizes = output
        .lines()
        .filter_map(|line| size(line.rsplit_once(": ")?.1.trim()));
    sizes.next_back()
}

/// What the user does to the device.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Tap(u32, u32),
    /// From a point to a point, in so many milliseconds. Both the same is a long press.
    Swipe((u32, u32), (u32, u32), u32),
    /// A key by Android's number: 4 is Back, 3 is Home.
    Key(u32),
    Text(String),
}

pub const KEY_HOME: u32 = 3;
pub const KEY_BACK: u32 = 4;
pub const KEY_UP: u32 = 19;
pub const KEY_DOWN: u32 = 20;
pub const KEY_LEFT: u32 = 21;
pub const KEY_RIGHT: u32 = 22;
pub const KEY_VOLUME_UP: u32 = 24;
pub const KEY_VOLUME_DOWN: u32 = 25;
pub const KEY_POWER: u32 = 26;
pub const KEY_TAB: u32 = 61;
pub const KEY_ENTER: u32 = 66;
pub const KEY_BACKSPACE: u32 = 67;
pub const KEY_DELETE: u32 = 112;
pub const KEY_RECENTS: u32 = 187;

impl Input {
    /// The line for the device's shell, or None if there is nothing to say. Android's `input`
    /// types only the letters of the Latin keyboard, so others are left out of a text.
    pub fn command(&self) -> Option<String> {
        Some(match self {
            Self::Tap(x, y) => format!("input tap {x} {y}"),
            Self::Swipe(from, to, ms) => {
                format!("input swipe {} {} {} {} {ms}", from.0, from.1, to.0, to.1)
            }
            Self::Key(key) => format!("input keyevent {key}"),
            Self::Text(text) => {
                let typed: String = text.chars().filter(|c| (' '..='~').contains(c)).collect();
                if typed.is_empty() {
                    return None;
                }
                // `%s` is how `input` is told of a space; the quotes are for the shell.
                let escaped = typed.replace('\'', "'\\''").replace(' ', "%s");
                format!("input text '{escaped}'")
            }
        })
    }

    /// Whether some of a text cannot be typed on the device.
    pub fn loses_letters(&self) -> bool {
        matches!(self, Self::Text(text) if text.chars().any(|c| !(' '..='~').contains(&c) && !c.is_control()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cuts at every `|`, as a stand-in for the real cutting of a stream.
    fn bars(stream: &[u8]) -> Vec<&[u8]> {
        let mut units = Vec::new();
        let mut start = None;
        for (at, byte) in stream.iter().enumerate() {
            if *byte == b'|' {
                units.extend(start.map(|start| &stream[start..at]));
                start = Some(at);
            }
        }
        units.extend(start.map(|start| &stream[start..]));
        units
    }

    #[test]
    fn keeps_the_unfinished_picture_until_the_next_begins() {
        let mut buffer = b"x|one|tw".to_vec();
        assert_eq!(complete_units(&mut buffer, bars), [b"|one".to_vec()]);
        assert_eq!(buffer, b"|tw");
        // Nothing new is complete yet.
        buffer.extend_from_slice(b"o");
        assert!(complete_units(&mut buffer, bars).is_empty());
        buffer.extend_from_slice(b"|three|");
        let units = complete_units(&mut buffer, bars);
        assert_eq!(units, [b"|two".to_vec(), b"|three".to_vec()]);
        assert_eq!(buffer, b"|");
        assert!(complete_units(&mut Vec::new(), bars).is_empty());
    }

    #[test]
    fn turns_pictures_into_colours() {
        // White, black, and the red, green and blue of video.
        let pixel = |y, u, v| rgba(1, 1, &[y], &[u], &[v])[..3].to_vec();
        assert_eq!(pixel(235, 128, 128), [255, 255, 255]);
        assert_eq!(pixel(16, 128, 128), [0, 0, 0]);
        let near = |got: Vec<u8>, want: [i32; 3]| {
            let close = got
                .iter()
                .zip(want)
                .all(|(g, w)| (i32::from(*g) - w).abs() <= 3);
            assert!(close, "{got:?} is not {want:?}");
        };
        near(pixel(81, 90, 240), [255, 0, 0]);
        near(pixel(145, 54, 34), [0, 255, 0]);
        near(pixel(41, 240, 110), [0, 0, 255]);
        // Four points share one pair of colour values, and odd sizes do not run over.
        let picture = rgba(3, 3, &[235; 9], &[128; 4], &[128; 4]);
        assert_eq!(picture.len(), 36);
        assert!(picture.chunks(4).all(|pixel| pixel == [255, 255, 255, 255]));
    }

    #[test]
    fn fits_videos_and_reads_sizes() {
        assert_eq!(fit((1080, 2400), 1440), (648, 1440));
        assert_eq!(fit((2400, 1080), 1440), (1440, 648));
        assert_eq!(fit((720, 1280), 1440), (720, 1280));
        assert_eq!(fit((1440, 3120), 1440), (664, 1440));
        let displays = "  init=1080x2400 440dpi cur=2400x1080 app=2274x1080 rng=1080x954-2400x2274";
        assert_eq!(screen_size(displays), Some((2400, 1080)));
        let plain = "Physical size: 1080x2400\nOverride size: 720x1600\n";
        assert_eq!(screen_size(plain), Some((720, 1600)));
        assert_eq!(screen_size("Physical size: 1080x2400"), Some((1080, 2400)));
        assert_eq!(screen_size("error: no devices"), None);
    }

    #[test]
    fn says_what_was_done_to_the_device() {
        let command = |input: Input| input.command().unwrap_or_default();
        assert_eq!(command(Input::Tap(10, 20)), "input tap 10 20");
        assert_eq!(
            command(Input::Swipe((1, 2), (3, 4), 250)),
            "input swipe 1 2 3 4 250"
        );
        assert_eq!(command(Input::Key(KEY_BACK)), "input keyevent 4");
        let text = Input::Text("it's a $HOME; rm".into());
        assert_eq!(command(text), "input text 'it'\\''s%sa%s$HOME;%srm'");
        let mixed = Input::Text("да ok\n".into());
        assert!(mixed.loses_letters());
        assert_eq!(command(mixed), "input text '%sok'");
        assert_eq!(Input::Text("привет".into()).command(), None);
        assert!(!Input::Text("ok".into()).loses_letters());
    }
}
