//! The "Performance" tab: how much of the device the application of the project takes.

use std::collections::VecDeque;
use std::path::PathBuf;

use super::Model;
use super::viewer::Tab;
use crate::backend::android::{DeviceState, same_device};
use crate::backend::performance::{self, Event, Session, Whose};
use crate::text::performance::{Battery, Memory, Sample};

/// Seconds that are kept.
pub const HISTORY: f64 = 300.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
}

#[derive(Default)]
pub struct Performance {
    pub open: bool,
    pub state: State,
    /// Name of the device being measured.
    pub device: String,
    serial: String,
    session: Option<Session>,
    /// Tells apart the measurements started one after another.
    run: u64,
    /// Whether the device answers.
    pub connected: bool,
    /// What adb has said if it does not.
    pub trouble: String,
    /// The application, while it runs.
    pub app: Option<String>,
    pub battery: Option<Battery>,
    /// The oldest first.
    pub samples: VecDeque<Sample>,
}

impl Performance {
    fn clear(&mut self) {
        self.samples.clear();
        self.battery = None;
        self.app = None;
    }

    fn receive(&mut self, event: Event) {
        match event {
            Event::App(app) => self.app = app,
            Event::Sample { sample, battery } => {
                self.connected = true;
                self.trouble.clear();
                self.battery = battery.or(self.battery);
                if self.app.is_none() {
                    return;
                }
                // The clock begins anew when the device is restarted.
                if self.samples.back().is_some_and(|s| s.time > sample.time) {
                    self.samples.clear();
                }
                self.samples.push_back(sample);
                let old = |s: &Sample| s.time < sample.time - HISTORY;
                while self.samples.front().is_some_and(old) {
                    self.samples.pop_front();
                }
            }
            Event::Lost(trouble) => {
                self.connected = false;
                self.trouble = trouble;
            }
        }
    }

    pub fn peak_cpu(&self) -> Option<f32> {
        self.samples.iter().filter_map(|s| s.cpu).reduce(f32::max)
    }

    pub fn peak_memory(&self) -> Option<Memory> {
        let known = self.samples.iter().filter_map(|s| s.memory);
        known.max_by_key(Memory::total)
    }

    /// The share of frames that were late, in percents. None if nothing was drawn.
    pub fn late_share(&self) -> Option<f32> {
        let sum = |value: fn(&Sample) -> Option<f32>| -> f32 {
            self.samples.iter().filter_map(value).sum()
        };
        let (frames, late) = (sum(|s| s.frames), sum(|s| s.late));
        (frames > 0.0).then(|| late / frames * 100.0)
    }
}

impl Model {
    /// Why nothing can be measured, or None if it can.
    pub fn performance_blocked(&self) -> Option<&'static str> {
        self.screens_blocked()
    }

    pub fn open_performance(&mut self) {
        self.performance.open = true;
        self.viewer.active = Tab::Performance;
    }

    pub fn close_performance(&mut self) {
        self.performance.open = false;
        self.reset_performance();
        self.viewer.leave(&Tab::Performance);
    }

    pub fn start_performance(&mut self) {
        if self.performance.state != State::Off {
            return;
        }
        if let Some(reason) = self.performance_blocked() {
            return self.toasts.warning(reason.to_string());
        }
        self.performance.clear();
        self.measure_performance();
    }

    pub fn stop_performance(&mut self) {
        let performance = &mut self.performance;
        performance.state = State::Off;
        performance.connected = false;
        performance.session = None;
        performance.run += 1;
    }

    /// Goes on with the device that is selected now, if it is another one.
    pub(super) fn follow_performance(&mut self) {
        if self.performance.state == State::Off {
            return;
        }
        let device = self.devices.selected();
        let online = device.filter(|device| device.state == DeviceState::Online);
        let Some(serial) = online.and_then(|device| device.serial.as_ref()) else {
            return;
        };
        if *serial == self.performance.serial {
            return;
        }
        if !same_device(serial, &self.performance.serial) {
            self.performance.clear();
        }
        self.measure_performance();
    }

    /// Another module or variant is another application.
    pub(super) fn restart_performance(&mut self) {
        if self.performance.state != State::Off {
            self.performance.clear();
            self.measure_performance();
        }
    }

    pub(super) fn reset_performance(&mut self) {
        self.stop_performance();
        self.performance.clear();
    }

    fn measure_performance(&mut self) {
        let (Some(project), Some(device)) = (self.project.path(), self.devices.selected()) else {
            return;
        };
        let (Some(serial), name) = (device.serial.clone(), device.name.clone()) else {
            return;
        };
        let whose = Whose::Project(PathBuf::from(project), self.build_config());
        let performance = &mut self.performance;
        performance.device = name;
        performance.serial = serial.clone();
        performance.state = State::Starting;
        performance.connected = false;
        performance.trouble.clear();
        performance.session = None;
        performance.run += 1;
        let run = performance.run;
        let events = self.jobs.channel(move |model, event| {
            if model.performance.run == run {
                model.performance.receive(event);
            }
        });
        let work = performance::start(self.sdk_project(), serial, whose, events);
        self.jobs.spawn(work, move |model, result| {
            // Otherwise it was stopped or started anew meanwhile.
            if model.performance.run != run {
                return;
            }
            match result {
                Ok(session) => {
                    model.performance.session = Some(session);
                    model.performance.state = State::On;
                }
                Err(e) => {
                    model.stop_performance();
                    let title = tr!("Производительность", "Performance");
                    model.toasts.error(title, e);
                }
            }
        });
    }

    #[cfg(test)]
    pub fn performance_event(&mut self, event: Event) {
        self.performance.receive(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(time: f64, cpu: f32, frames: f32, late: f32) -> Event {
        Event::Sample {
            sample: Sample {
                time,
                cpu: Some(cpu),
                frames: Some(frames),
                late: Some(late),
                memory: None,
            },
            battery: None,
        }
    }

    #[test]
    fn keeps_the_last_minutes() {
        let mut p = Performance::default();
        assert_eq!((p.peak_cpu(), p.late_share()), (None, None));
        // Nothing is noted down until the application runs.
        p.receive(sample(1.0, 90.0, 0.0, 0.0));
        assert!(p.samples.is_empty() && p.connected);
        p.receive(Event::App(Some("com.shop".into())));
        for second in 0..400 {
            p.receive(sample(second as f64, second as f32 / 10.0, 50.0, 5.0));
        }
        assert_eq!(p.samples.len(), 301);
        assert_eq!(p.samples[0].time, 99.0);
        assert_eq!((p.peak_cpu(), p.late_share()), (Some(39.9), Some(10.0)));
        // The connection is lost, but not what is known.
        p.receive(Event::Lost("device offline".into()));
        assert!(!p.connected && p.samples.len() == 301);
        // The device was restarted.
        p.receive(sample(10.0, 1.0, 0.0, 0.0));
        assert_eq!(p.samples.len(), 1);
        assert!(p.connected && p.trouble.is_empty());
    }
}
