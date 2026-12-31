//! How an application performs, out of what Android tells about its processes. Most of it are
//! counters that only grow, so two answers are compared.

/// Begins a part of the answer. The parts are asked for with one command, so that they are of
/// the same moment and adb is started once.
const MARK: &str = "@@";
/// Longer than this between two answers is a gap: the device was out of reach.
pub const MAX_GAP: f64 = 15.0;

/// Memory in bytes, by what it is used for.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Memory {
    pub java: u64,
    pub native: u64,
    pub graphics: u64,
    /// Code, stacks and what the system keeps for the application.
    pub other: u64,
}

impl Memory {
    pub fn total(&self) -> u64 {
        self.java + self.native + self.graphics + self.other
    }

    fn add(&mut self, more: Memory) {
        self.java += more.java;
        self.native += more.native;
        self.graphics += more.graphics;
        self.other += more.other;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    pub percent: u32,
    /// In degrees Celsius.
    pub temperature: f32,
    pub charging: bool,
}

/// Frames drawn since the process has started.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Frames {
    total: u64,
    /// Those that were not ready in time.
    late: u64,
}

/// The processor's time a process has used, in ticks, and the moment it was started: a number
/// may be given to another process.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Process {
    pid: u32,
    started: u64,
    used: u64,
}

/// One answer of the device.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Reading {
    /// Seconds since the device was turned on. Its own clock, so delays of adb do not matter.
    time: f64,
    /// Ticks of all cores together, idle ones too.
    ticks: u64,
    processes: Vec<Process>,
    frames: Option<Frames>,
    pub memory: Option<Memory>,
    pub battery: Option<Battery>,
}

/// What the application was doing between two answers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sample {
    /// Seconds since the device was turned on.
    pub time: f64,
    /// Percents of all cores together.
    pub cpu: Option<f32>,
    /// Frames in a second.
    pub frames: Option<f32>,
    /// Those of them that were late.
    pub late: Option<f32>,
    pub memory: Option<Memory>,
}

/// The command to ask about processes with. Numbers only, so there is nothing to escape.
pub fn question(pids: &[u32], memory: bool, battery: bool) -> String {
    let mut ask =
        format!("echo {MARK}time; cat /proc/uptime; echo {MARK}cpu; head -n 1 /proc/stat");
    for pid in pids {
        ask.push_str(&format!("; cat /proc/{pid}/stat 2>/dev/null"));
    }
    for pid in pids {
        ask.push_str(&format!(
            "; echo {MARK}frames; dumpsys gfxinfo {pid} | grep -E '^(Total frames|Janky frames:)'"
        ));
    }
    for pid in pids.iter().filter(|_| memory) {
        ask.push_str(&format!("; echo {MARK}memory; dumpsys meminfo {pid}"));
    }
    if battery {
        ask.push_str(&format!("; echo {MARK}battery; dumpsys battery"));
    }
    ask
}

/// None if this is no answer to the question.
pub fn parse(answer: &str) -> Option<Reading> {
    let mut reading = Reading::default();
    for part in answer.split(MARK).skip(1) {
        let (name, text) = part.split_once('\n').unwrap_or((part, ""));
        match name.trim() {
            "time" => reading.time = text.split_whitespace().next()?.parse().ok()?,
            "cpu" => {
                let mut lines = text.lines();
                reading.ticks = ticks(lines.next()?)?;
                reading.processes = lines.filter_map(process).collect();
            }
            "frames" => {
                if let Some(more) = frames(text) {
                    let frames = reading.frames.get_or_insert_default();
                    frames.total += more.total;
                    frames.late += more.late;
                }
            }
            "memory" => {
                if let Some(more) = memory(text) {
                    reading.memory.get_or_insert_default().add(more);
                }
            }
            "battery" => reading.battery = battery(text),
            _ => {}
        }
    }
    (reading.time > 0.0 && reading.ticks > 0).then_some(reading)
}

/// `cpu  309943 60363 322071 9363492 9402 59137 5455 365 316 0`
fn ticks(line: &str) -> Option<u64> {
    let numbers = line.strip_prefix("cpu ")?.split_whitespace();
    // The last two, of virtual machines, are a part of the first two.
    Some(numbers.take(8).filter_map(|n| n.parse::<u64>().ok()).sum())
}

/// `6130 (ndroid.systemui) S 2377 …`. The name may have spaces and brackets in it.
fn process(line: &str) -> Option<Process> {
    let (head, tail) = line.rsplit_once(')')?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    // Counted from the state, the third one in the documentation.
    let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
    Some(Process {
        pid: head.split_whitespace().next()?.parse().ok()?,
        used: field(14)? + field(15)?,
        started: field(22)?,
    })
}

/// The number after `name` in the first line that begins with it.
fn number(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines().map(str::trim_start);
    let rest = lines.find_map(|line| line.strip_prefix(name))?;
    let word = rest
        .trim_start_matches([':', ' '])
        .split_whitespace()
        .next()?;
    word.parse().ok()
}

fn frames(text: &str) -> Option<Frames> {
    Some(Frames {
        total: number(text, "Total frames rendered")?,
        late: number(text, "Janky frames:")?,
    })
}

/// The summary, which is there since Android 6. In kilobytes.
fn memory(text: &str) -> Option<Memory> {
    let (_, summary) = text.split_once("App Summary")?;
    let read = |name| number(summary, name).unwrap_or(0) * 1024;
    let total = match number(summary, "TOTAL PSS:") {
        Some(total) => total,
        // Before Android 12.
        None => number(summary, "TOTAL:")?,
    } * 1024;
    let (java, native, graphics) = (read("Java Heap:"), read("Native Heap:"), read("Graphics:"));
    Some(Memory {
        java,
        native,
        graphics,
        other: total.saturating_sub(java + native + graphics),
    })
}

fn battery(text: &str) -> Option<Battery> {
    let level = number(text, "level:")?;
    let scale = number(text, "scale:").filter(|scale| *scale > 0);
    let plugged = |line: &str| line.contains(" powered: true");
    Some(Battery {
        percent: (level * 100 / scale.unwrap_or(100)) as u32,
        temperature: number(text, "temperature:")? as f32 / 10.0,
        charging: text.lines().any(plugged),
    })
}

impl Reading {
    /// Whether any of the processes asked about still runs.
    pub fn is_alive(&self) -> bool {
        !self.processes.is_empty()
    }

    /// What was going on since `before`.
    pub fn since(&self, before: Option<&Reading>) -> Sample {
        let mut sample = Sample {
            time: self.time,
            memory: self.memory,
            ..Default::default()
        };
        let Some(before) = before else {
            return sample;
        };
        let seconds = self.time - before.time;
        if seconds <= 0.0 || seconds > MAX_GAP {
            return sample;
        }
        let ticks = self.ticks.saturating_sub(before.ticks);
        let used: u64 = self
            .processes
            .iter()
            .filter_map(|now| {
                let same = |p: &&Process| (p.pid, p.started) == (now.pid, now.started);
                let before = before.processes.iter().find(same)?;
                Some(now.used.saturating_sub(before.used))
            })
            .sum();
        if ticks > 0 {
            sample.cpu = Some((used as f32 / ticks as f32 * 100.0).min(100.0));
        }
        if let (Some(now), Some(before)) = (self.frames, before.frames)
            // Otherwise a process has gone, and its frames with it.
            && now.total >= before.total
            && now.late >= before.late
        {
            let rate = |count: u64| (count as f64 / seconds) as f32;
            sample.frames = Some(rate(now.total - before.total));
            sample.late = Some(rate(now.late - before.late));
        }
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "@@time
26163.31 93634.98
@@cpu
cpu  309943 60363 322071 9363492 9402 59137 5455 365 316 0
6130 (droid (x) shop) S 2377 2377 0 0 -1 4194624 1550273 0 74178 0 12941 5217 0 0 20 0 139 0 6821 18532065280 97089
@@frames
Total frames rendered: 32952
Janky frames: 1976 (6.00%)
@@memory
Applications Memory Usage (in Kilobytes):
        TOTAL   370836   185280    73536    96761   445252   261596   166254    90580

 App Summary
                       Pss(KB)                        Rss(KB)
           Java Heap:    66016                          99648
         Native Heap:    54216                          59444
                Code:    64496                         209596
            Graphics:    57964                          57968
             Unknown:                                   16244

           TOTAL PSS:   370836            TOTAL RSS:   445252
@@battery
Current Battery Service state:
  AC powered: false
  USB powered: true
  Max charging current: 0
  level: 89
  scale: 100
  temperature: 287
";

    #[test]
    fn reads_an_answer() {
        let reading = parse(ANSWER).unwrap();
        assert_eq!((reading.time, reading.ticks), (26163.31, 10_130_228));
        let process = Process {
            pid: 6130,
            started: 6821,
            used: 18158,
        };
        assert_eq!(reading.processes, [process]);
        let memory = reading.memory.unwrap();
        assert_eq!(memory.java, 66016 * 1024);
        assert_eq!(memory.other, (370836 - 66016 - 54216 - 57964) * 1024);
        assert_eq!(memory.total(), 370836 * 1024);
        let battery = Battery {
            percent: 89,
            temperature: 28.7,
            charging: true,
        };
        assert_eq!(reading.battery, Some(battery));
        // Android 11 and older name the sum in another way.
        let old = ANSWER.replace("TOTAL PSS:   370836 ", "TOTAL:   370836 ");
        assert_eq!(parse(&old).unwrap().memory, Some(memory));
        // Windows' adb may add its own ends of lines.
        assert_eq!(parse(&ANSWER.replace('\n', "\r\n")), Some(reading));
    }

    #[test]
    fn understands_that_there_is_nothing() {
        for answer in ["", "error: closed", "@@time\n@@cpu\n"] {
            assert_eq!(parse(answer), None, "{answer}");
        }
        let gone = "@@time\n5.0 1.0\n@@cpu\ncpu  1 1 1 1 0 0 0 0 0 0\n@@frames\n\
                    @@memory\nNo process found for: 7\n";
        let reading = parse(gone).unwrap();
        assert!(!reading.is_alive());
        assert_eq!((reading.frames, reading.memory), (None, None));
    }

    fn reading(
        time: f64,
        ticks: u64,
        processes: &[(u32, u64, u64)],
        frames: (u64, u64),
    ) -> Reading {
        let process = |&(pid, started, used)| Process { pid, started, used };
        Reading {
            time,
            ticks,
            processes: processes.iter().map(process).collect(),
            frames: Some(Frames {
                total: frames.0,
                late: frames.1,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn compares_two_answers() {
        let before = reading(100.0, 1000, &[(1, 5, 50), (2, 6, 10)], (600, 6));
        let after = reading(102.0, 2600, &[(1, 5, 200), (2, 6, 20)], (720, 12));
        let sample = after.since(Some(&before));
        assert_eq!(sample.cpu, Some(10.0));
        assert_eq!((sample.frames, sample.late), (Some(60.0), Some(3.0)));
        // Nothing to compare with.
        assert_eq!(after.since(None).cpu, None);
        // The device has been restarted, or was away for long.
        assert_eq!(before.since(Some(&after)).cpu, None);
        let late = reading(200.0, 9000, &[(1, 5, 900)], (900, 12));
        assert_eq!(late.since(Some(&before)).cpu, None);
    }

    #[test]
    fn another_process_is_not_compared() {
        let before = reading(100.0, 1000, &[(1, 5, 500)], (600, 6));
        // The same number, started later: what it has used before is not known.
        let after = reading(101.0, 1800, &[(1, 99, 700)], (3, 0));
        let sample = after.since(Some(&before));
        assert_eq!((sample.cpu, sample.frames), (Some(0.0), None));
    }

    #[test]
    fn asks_for_what_is_needed() {
        let ask = question(&[7, 8], false, false);
        assert!(ask.contains("/proc/7/stat") && ask.contains("gfxinfo 8"));
        assert!(!ask.contains("meminfo") && !ask.contains("battery"));
        let ask = question(&[7], true, true);
        assert!(ask.contains("meminfo 7") && ask.contains("dumpsys battery"));
    }
}
