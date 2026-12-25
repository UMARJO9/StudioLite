//! The device's screen as live video. The device records its screen (`screenrecord`, a part
//! of Android) and sends H.264 through adb; the pictures are decoded here. What the user
//! does with the mouse and the keyboard goes back as `input` commands.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rusty_h264_decoder::{Decoder, au_is_idr, split_access_units};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::process::{command, run_capture};
use crate::backend::sdk;
use crate::text::video::{self, Input};

/// The longer side of the video. Enough for a window, and quick to decode.
const LONGEST: u32 = 1440;
const BIT_RATE: &str = "6000000";
/// Android stops a recording after three minutes at most; another is started at once.
const TIME_LIMIT: &str = "180";
const ADB_TIMEOUT: Duration = Duration::from_secs(8);
/// The device sends a picture in one piece: a pause this long means it has ended.
const PICTURE_END: Duration = Duration::from_millis(50);
/// A recording that ends sooner than this has not worked.
const TOO_SHORT: Duration = Duration::from_secs(2);
/// Whether the device was turned is looked up this often.
const TURN_CHECK: Duration = Duration::from_secs(3);
/// With more parts than this waiting to be decoded, a decoded picture is not shown.
const BEHIND: usize = 8;
/// More pictures than this waiting to be decoded means the decoder cannot keep up.
const MAX_WAITING: usize = 45;

/// A decoded picture, four bytes for every point.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub enum Event {
    /// A new picture is ready to be taken.
    Picture,
    /// The size of the device's screen as it is turned now.
    Screen(u32, u32),
    /// Showing has stopped for good, and why.
    Failed(String),
}

struct Adb {
    program: PathBuf,
    serial: String,
}

impl Adb {
    async fn screen(&self) -> AppResult<(u32, u32)> {
        // The first knows how the device is turned; the second is there on every Android.
        for args in [
            &["shell", "dumpsys", "window", "displays"][..],
            &["shell", "wm", "size"],
        ] {
            let mut cmd = command(&self.program);
            cmd.args(["-s", &self.serial]).args(args);
            let out = run_capture(cmd, "adb", ADB_TIMEOUT).await?;
            if let Some(size) = video::screen_size(&String::from_utf8_lossy(&out.stdout)) {
                return Ok(size);
            }
        }
        Err(AppError::Mirror(
            tr!(
                "не удалось узнать размер экрана устройства",
                "could not get the size of the device screen"
            )
            .into(),
        ))
    }
}

/// What the decoder is given.
enum Piece {
    /// A recording has begun: nothing of the former one is needed.
    Start,
    Unit(Vec<u8>),
}

struct Shared {
    latest: Mutex<Option<Picture>>,
    /// Pictures on their way to the decoder.
    waiting: AtomicUsize,
    /// The recording has to be started anew: the stream is broken or the device was turned.
    restart: AtomicBool,
    /// Pictures decoded since the recording began.
    decoded: AtomicUsize,
    /// What the decoder said of the stream last time it gave up on it.
    failure: Mutex<Option<String>>,
}

impl Shared {
    fn new() -> Self {
        Self {
            latest: Mutex::new(None),
            waiting: AtomicUsize::new(0),
            restart: AtomicBool::new(false),
            decoded: AtomicUsize::new(0),
            failure: Mutex::new(None),
        }
    }
}

/// Decodes on a thread of its own: a picture takes several milliseconds of plain work.
fn decode(pieces: mpsc::Receiver<Piece>, shared: Arc<Shared>, events: Channel<Event>) {
    let mut decoder = Decoder::new();
    // After a failure nothing can be trusted until a picture that needs no others.
    let mut broken = false;
    for piece in pieces {
        let unit = match piece {
            Piece::Start => {
                decoder = Decoder::new();
                broken = false;
                shared.decoded.store(0, Ordering::Relaxed);
                continue;
            }
            Piece::Unit(unit) => unit,
        };
        // How many still wait once this one is done with.
        let done = || {
            let less = |waiting: usize| Some(waiting.saturating_sub(1));
            let before = shared
                .waiting
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, less);
            before.unwrap_or(0).saturating_sub(1)
        };
        if broken && !au_is_idr(&unit) {
            done();
            continue;
        }
        // The stream comes from outside; whatever is in it must not stop the program.
        let decoded =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decoder.decode(&unit)));
        let left = done();
        match decoded {
            Ok(Ok(Some(frame))) => {
                broken = false;
                shared.decoded.fetch_add(1, Ordering::Relaxed);
                // Not worth turning into colours if many wait: a newer one comes at once.
                // A few always wait, as a picture may come in several parts.
                if left <= BEHIND {
                    let (width, height) = (frame.width, frame.height);
                    let rgba = video::rgba(width, height, &frame.y, &frame.u, &frame.v);
                    let picture = Picture {
                        width,
                        height,
                        rgba,
                    };
                    *shared.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture);
                    events.send(Event::Picture);
                }
                decoder.recycle_frame(frame);
            }
            Ok(Ok(None)) => {}
            failed => {
                let reason = match failed {
                    Ok(Err(e)) => e.to_string(),
                    _ => {
                        decoder = Decoder::new();
                        tr!("сбой декодера", "decoder failure").to_string()
                    }
                };
                *shared.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
                broken = true;
                // A still screen would not send such a picture for a long time.
                shared.restart.store(true, Ordering::Relaxed);
            }
        }
    }
}

/// One recording, from its start to its end. Returns how it ended.
async fn record(
    adb: &Adb,
    size: (u32, u32),
    pieces: &mpsc::Sender<Piece>,
    shared: &Shared,
) -> Result<(), String> {
    let mut cmd = command(&adb.program);
    let size = format!("{}x{}", size.0, size.1);
    cmd.args(["-s", &adb.serial, "exec-out", "screenrecord"]);
    cmd.args(["--output-format=h264", "--size", &size]);
    cmd.args(["--bit-rate", BIT_RATE, "--time-limit", TIME_LIMIT, "-"]);
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("adb: {e}"))?;
    let mut output = child
        .stdout
        .take()
        .ok_or(tr!("adb: нет вывода", "adb: no output"))?;
    let started = Instant::now();
    let _ = pieces.send(Piece::Start);
    shared.waiting.store(0, Ordering::Relaxed);
    let mut buffer = Vec::with_capacity(256 * 1024);
    let mut chunk = vec![0; 64 * 1024];
    let send = |unit: Vec<u8>| {
        shared.waiting.fetch_add(1, Ordering::Relaxed);
        let _ = pieces.send(Piece::Unit(unit));
    };
    let mut got_any = false;
    loop {
        if shared.restart.swap(false, Ordering::Relaxed) {
            let failure = shared
                .failure
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            return match failure {
                // Not one picture of this recording could be shown.
                Some(reason) if shared.decoded.load(Ordering::Relaxed) == 0 => Err(trf!(
                    "видео этого устройства не удалось раскодировать ({reason})",
                    "could not decode the video from this device ({reason})"
                )),
                _ => Ok(()),
            };
        }
        if shared.waiting.load(Ordering::Relaxed) > MAX_WAITING {
            // Falling behind more and more would show the past; better begin again.
            return Ok(());
        }
        let read = tokio::time::timeout(PICTURE_END, output.read(&mut chunk)).await;
        match read {
            Ok(Ok(0)) | Ok(Err(_)) => break,
            Ok(Ok(size)) => {
                got_any = true;
                buffer.extend_from_slice(&chunk[..size]);
                for unit in video::complete_units(&mut buffer, split_access_units) {
                    send(unit);
                }
            }
            // Nothing more comes: what is there is a whole picture.
            Err(_) if !buffer.is_empty() => send(std::mem::take(&mut buffer)),
            Err(_) => {}
        }
    }
    if got_any && started.elapsed() >= TOO_SHORT {
        return Ok(());
    }
    let mut errors = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let reading = stderr.read_to_string(&mut errors);
        let _ = tokio::time::timeout(Duration::from_secs(1), reading).await;
    }
    let errors = errors.trim();
    Err(match errors.is_empty() {
        true => tr!(
            "устройство не передаёт видео экрана",
            "the device sends no video of its screen"
        )
        .to_string(),
        false => errors.lines().last().unwrap_or(errors).to_string(),
    })
}

/// Records again and again until dropped.
async fn stream(adb: Arc<Adb>, shared: Arc<Shared>, events: Channel<Event>) {
    let (pieces, received) = mpsc::channel();
    let (decoding, sink) = (shared.clone(), events.clone());
    std::thread::spawn(move || decode(received, decoding, sink));
    let mut failures = 0;
    loop {
        let screen = match adb.screen().await {
            Ok(screen) => screen,
            Err(e) => return events.send(Event::Failed(e.to_string())),
        };
        events.send(Event::Screen(screen.0, screen.1));
        let size = video::fit(screen, LONGEST);
        // Watches for the device being turned while the recording goes on.
        let turned = async {
            loop {
                tokio::time::sleep(TURN_CHECK).await;
                if adb.screen().await.is_ok_and(|now| now != screen) {
                    shared.restart.store(true, Ordering::Relaxed);
                }
            }
        };
        let recorded = tokio::select! {
            recorded = record(&adb, size, &pieces, &shared) => recorded,
            () = turned => Ok(()),
        };
        match recorded {
            Ok(()) => failures = 0,
            Err(reason) => {
                failures += 1;
                if failures >= 3 {
                    return events.send(Event::Failed(reason));
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

/// Passes what the user does on to one shell on the device, in order.
async fn control(adb: Arc<Adb>, mut inputs: UnboundedReceiver<Input>) {
    let mut shell: Option<tokio::process::Child> = None;
    while let Some(input) = inputs.recv().await {
        let Some(line) = input.command() else {
            continue;
        };
        // One more try with a new shell if the old one is gone.
        for _ in 0..2 {
            if shell.is_none() {
                let mut cmd = command(&adb.program);
                cmd.args(["-s", &adb.serial, "shell"]);
                cmd.stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                shell = cmd.spawn().ok();
            }
            let stdin = shell.as_mut().and_then(|shell| shell.stdin.as_mut());
            let Some(stdin) = stdin else {
                break;
            };
            let text = format!("{line}\n");
            let written = stdin.write_all(text.as_bytes()).await;
            if written.is_ok() && stdin.flush().await.is_ok() {
                break;
            }
            shell = None;
        }
    }
}

/// Showing a device's screen. Dropping it stops everything.
pub struct Session {
    shared: Arc<Shared>,
    inputs: UnboundedSender<Input>,
    tasks: Vec<AbortHandle>,
}

impl Session {
    /// The latest picture, if there is one that was not taken yet.
    pub fn take_picture(&self) -> Option<Picture> {
        self.shared
            .latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub fn send(&self, input: Input) {
        let _ = self.inputs.send(input);
    }

    /// Begins the recording anew, for a picture that got stuck.
    pub fn restart(&self) {
        self.shared.restart.store(true, Ordering::Relaxed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

pub async fn start(
    project: Option<String>,
    serial: String,
    events: Channel<Event>,
) -> AppResult<Session> {
    let sdk = sdk::locate_for(project.as_deref()).await?;
    let adb = Arc::new(Adb {
        program: sdk.adb,
        serial,
    });
    // Tells at once if the device does not answer.
    let screen = adb.screen().await?;
    events.send(Event::Screen(screen.0, screen.1));
    let shared = Arc::new(Shared::new());
    let (inputs, received) = unbounded_channel();
    let streaming = tokio::spawn(stream(adb.clone(), shared.clone(), events));
    let controlling = tokio::spawn(control(adb, received));
    Ok(Session {
        shared,
        inputs,
        tasks: vec![streaming.abort_handle(), controlling.abort_handle()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream that arrives in small pieces gives the same pictures as one that is whole.
    #[test]
    fn decodes_a_stream_that_comes_in_pieces() {
        let stream = include_bytes!("../../assets/tests/screen.h264");
        let shared = Arc::new(Shared::new());
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        let events = Channel::new(move |event| {
            if matches!(event, Event::Picture) {
                counter.fetch_add(1, Ordering::Relaxed);
            }
        });
        let (pieces, received) = mpsc::channel();
        let decoding = shared.clone();
        let thread = std::thread::spawn(move || decode(received, decoding, events));
        pieces.send(Piece::Start).unwrap();
        let mut buffer = Vec::new();
        let mut units = 0;
        let mut send = |unit: Vec<u8>| {
            units += 1;
            shared.waiting.fetch_add(1, Ordering::Relaxed);
            pieces.send(Piece::Unit(unit)).unwrap();
            // One at a time, as a slow device would send them.
            while shared.waiting.load(Ordering::Relaxed) > 0 {
                std::thread::yield_now();
            }
        };
        for chunk in stream.chunks(700) {
            buffer.extend_from_slice(chunk);
            for unit in video::complete_units(&mut buffer, split_access_units) {
                send(unit);
            }
        }
        send(std::mem::take(&mut buffer));
        // Nonsense in the middle of a stream is passed over.
        send(vec![0, 0, 0, 1, 0x65, 0xff, 0x00, 0x12]);
        drop(pieces);
        thread.join().unwrap();
        assert_eq!((units, seen.load(Ordering::Relaxed)), (7, 6));
        assert!(shared.restart.load(Ordering::Relaxed));
        assert!(shared.failure.lock().unwrap().is_some());
        assert_eq!(shared.decoded.load(Ordering::Relaxed), 6);
        let picture = shared.latest.lock().unwrap().take().unwrap();
        assert_eq!((picture.width, picture.height), (96, 160));
        assert_eq!(picture.rgba.len(), 96 * 160 * 4);
    }

    /// A picture that comes in four parts is shown although the parts of the next already wait.
    #[test]
    fn shows_pictures_that_come_in_parts() {
        let stream = include_bytes!("../../assets/tests/screen-parts.h264");
        let shared = Arc::new(Shared::new());
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        let events = Channel::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        let (pieces, received) = mpsc::channel();
        let units = split_access_units(stream);
        assert_eq!(units.len(), 16);
        // All of them wait at once, as when they arrive together.
        shared.waiting.store(8, Ordering::Relaxed);
        for unit in &units[..8] {
            pieces.send(Piece::Unit(unit.to_vec())).unwrap();
        }
        drop(pieces);
        decode(received, shared.clone(), events);
        assert_eq!(seen.load(Ordering::Relaxed), 2);
        assert_eq!(shared.waiting.load(Ordering::Relaxed), 0);
    }

    /// The colours are those another decoder gives for the first picture.
    #[test]
    fn the_first_picture_has_the_right_colours() {
        let stream = include_bytes!("../../assets/tests/screen.h264");
        let units = split_access_units(stream);
        let frame = Decoder::new().decode(units[0]).unwrap().unwrap();
        let rgba = video::rgba(frame.width, frame.height, &frame.y, &frame.u, &frame.v);
        let expected = [
            ((0, 0), [126, 1, 255]),
            ((48, 80), [0, 0, 254]),
            ((95, 159), [0, 255, 255]),
            ((10, 150), [253, 0, 0]),
        ];
        for ((x, y), colour) in expected {
            let at = (y * frame.width + x) * 4;
            let close = (0..3).all(|i| (i32::from(rgba[at + i]) - colour[i]).abs() <= 4);
            assert!(
                close,
                "{:?} at {x},{y} is not {colour:?}",
                &rgba[at..at + 3]
            );
        }
    }
}
