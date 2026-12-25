//! The "Device" tab: the screen of the chosen device as live video, worked with the mouse
//! and the keyboard.

use super::Model;
use super::viewer::Tab;
use crate::backend::mirror::{self, Event, Picture, Session};
use crate::text::video::Input;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Off,
    Starting,
    On,
}

#[derive(Default)]
pub struct Mirror {
    pub open: bool,
    pub state: State,
    /// Name of the device being shown.
    pub device: String,
    pub serial: String,
    /// The size of its screen as it is turned now.
    pub screen: Option<(u32, u32)>,
    /// Why showing has stopped by itself.
    pub error: Option<String>,
    /// A picture has come since showing began.
    pub seen: bool,
    session: Option<Session>,
    /// It was said once that only Latin letters can be typed.
    warned: bool,
    /// Tells apart the showings started one after another.
    run: u64,
}

impl Mirror {
    /// The latest picture, if it was not taken yet.
    pub fn take_picture(&self) -> Option<Picture> {
        self.session.as_ref()?.take_picture()
    }
}

impl Model {
    pub fn open_mirror(&mut self) {
        self.mirror.open = true;
        self.viewer.active = Tab::Mirror;
        if self.mirror.state == State::Off && self.mirror_blocked().is_none() {
            self.start_mirror();
        }
    }

    /// The device would go on recording unseen, so closing also stops.
    pub fn close_mirror(&mut self) {
        self.mirror.open = false;
        self.stop_mirror();
    }

    /// Why the screen cannot be shown, or None if it can.
    pub fn mirror_blocked(&self) -> Option<&'static str> {
        self.screens_blocked()
    }

    /// Whether another device is chosen than the one being shown.
    pub fn mirror_is_of_another(&self) -> bool {
        let chosen = self
            .devices
            .selected()
            .and_then(|device| device.serial.as_deref());
        self.mirror.state != State::Off && chosen.is_some_and(|serial| serial != self.mirror.serial)
    }

    /// Shows the chosen device, from the beginning.
    pub fn start_mirror(&mut self) {
        self.stop_mirror();
        if let Some(reason) = self.mirror_blocked() {
            return self.toasts.warning(reason.to_string());
        }
        let Some(device) = self.devices.selected() else {
            return;
        };
        let Some(serial) = device.serial.clone() else {
            return;
        };
        let mirror = &mut self.mirror;
        mirror.device = device.name.clone();
        mirror.serial = serial.clone();
        mirror.state = State::Starting;
        mirror.screen = None;
        let run = mirror.run;
        let events = self.jobs.channel(move |model, event| {
            if model.mirror.run == run {
                model.mirror_event(event);
            }
        });
        let work = mirror::start(self.sdk_project(), serial, events);
        self.jobs.spawn(work, move |model, result| {
            let mirror = &mut model.mirror;
            // Stopped or started anew meanwhile: the session ends by being dropped.
            if mirror.run != run || mirror.state != State::Starting {
                return;
            }
            match result {
                Ok(session) => {
                    mirror.session = Some(session);
                    mirror.state = State::On;
                }
                Err(e) => {
                    mirror.state = State::Off;
                    mirror.error = Some(e.to_string());
                }
            }
        });
    }

    pub fn stop_mirror(&mut self) {
        let mirror = &mut self.mirror;
        mirror.state = State::Off;
        mirror.session = None;
        mirror.error = None;
        mirror.seen = false;
        mirror.run += 1;
    }

    fn mirror_event(&mut self, event: Event) {
        let mirror = &mut self.mirror;
        match event {
            Event::Picture => mirror.seen = true,
            Event::Screen(width, height) => mirror.screen = Some((width, height)),
            Event::Failed(reason) => {
                self.stop_mirror();
                self.mirror.error = Some(reason);
            }
        }
    }

    /// Passes on to the device what the user did.
    pub fn mirror_input(&mut self, input: Input) {
        let Some(session) = &self.mirror.session else {
            return;
        };
        if input.loses_letters() && !self.mirror.warned {
            self.mirror.warned = true;
            let text = tr!(
                "На устройство через adb можно печатать только латиницу, цифры и знаки. \
                        Остальные буквы пропускаются.",
                "Only Latin letters, digits and signs can be typed on a device over adb. \
                 Other letters are skipped."
            );
            self.toasts.warning(text.to_string());
        }
        session.send(input);
    }

    /// Begins the video anew, for a picture that got stuck.
    pub fn refresh_mirror(&mut self) {
        if let Some(session) = &self.mirror.session {
            session.restart();
        }
    }
}
