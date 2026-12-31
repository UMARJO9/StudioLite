//! Phones and emulators, and which of them Run uses.

use serde::{Deserialize, Serialize};

use super::Model;
use crate::backend::android::{self, BootEvent, BootStage, Device, DeviceState};

#[derive(Default)]
pub struct Devices {
    pub list: Vec<Device>,
    pub loading: bool,
    /// What is being loaded is out of date already.
    again: bool,
    /// Why the list is empty (e.g. SDK not found). Shown inside the selector.
    pub error: Option<String>,
    selection: Option<Selection>,
    /// The user picked this device, as opposed to it being the first one found. Such a choice is
    /// never replaced on its own: Run must not install the app on some other device.
    chosen: bool,
    /// AVD being started from the selector, with its latest progress.
    pub booting: Option<(String, Option<BootEvent>)>,
}

/// Keeps the AVD name too, so the selection survives the emulator starting or stopping.
#[derive(Clone, Serialize, Deserialize)]
struct Selection {
    id: String,
    avd: Option<String>,
    name: Option<String>,
}

impl From<&Device> for Selection {
    fn from(device: &Device) -> Self {
        Self {
            id: device.id.clone(),
            avd: device.avd.clone(),
            name: Some(device.name.clone()),
        }
    }
}

pub fn boot_stage_text(event: &BootEvent) -> String {
    let stage = match event.stage {
        BootStage::Launching => tr!("запуск", "starting"),
        BootStage::WaitingForDevice => tr!("ожидание устройства", "waiting for the device"),
        BootStage::Booting => tr!("загрузка Android", "Android is booting"),
        BootStage::Ready => tr!("готов", "ready"),
    };
    trf!("{stage}, {} с", "{stage}, {} s", event.elapsed_secs)
}

impl Devices {
    pub fn selected(&self) -> Option<&Device> {
        let id = &self.selection.as_ref()?.id;
        self.list.iter().find(|device| device.id == *id)
    }

    /// Name of the chosen device while it is not connected.
    pub fn missing(&self) -> Option<&str> {
        let selection = self.selection.as_ref().filter(|_| self.chosen)?;
        let name = selection
            .name
            .as_deref()
            .or(selection.avd.as_deref())
            .unwrap_or(&selection.id);
        self.selected().is_none().then_some(name)
    }

    /// Keeps the selection pointing at the same device after the list changes.
    pub(super) fn show(&mut self, list: Vec<Device>) {
        self.list = list;
        let find = |check: &dyn Fn(&&Device) -> bool| self.list.iter().find(check);
        let same = self.selection.as_ref().and_then(|selection| {
            // The same AVD in another state: `avd:Pixel_7` became `emulator-5554` or vice versa.
            find(&|d| d.id == selection.id)
                .or_else(|| find(&|d| d.avd.is_some() && d.avd == selection.avd))
        });
        let first = || find(&|d| d.state == DeviceState::Online).or(self.list.first());
        let device = same.or_else(|| if self.chosen { None } else { first() });
        if let Some(selection) = device.map(Selection::from) {
            self.selection = Some(selection);
        }
    }

    pub fn is_booting(&self, device: &Device) -> bool {
        let booting = self.booting.as_ref().map(|(avd, _)| avd);
        booting.is_some() && booting == device.avd.as_ref()
    }
}

impl Model {
    pub(super) fn restore_device(&mut self) {
        self.devices.selection = self.setting("selectedDevice");
        self.devices.chosen = self.devices.selection.is_some();
    }

    /// The user's choice; remembered between sessions.
    pub fn select_device(&mut self, device: &Device) {
        let selection = Selection::from(device);
        self.save_setting("selectedDevice", &selection);
        self.devices.selection = Some(selection);
        self.devices.chosen = true;
        self.follow_logcat();
        self.follow_performance();
    }

    /// The SDK a project points at is run to list devices, so only a trusted project has a say.
    pub(super) fn sdk_project(&self) -> Option<String> {
        self.project
            .path()
            .filter(|_| self.project.trusted())
            .map(String::from)
    }

    /// The programs that list devices have changed.
    pub(super) fn refresh_devices_anew(&mut self) {
        self.devices.again = self.devices.loading;
        self.refresh_devices(false);
    }

    /// `notify` shows a failure as a message; otherwise it is only seen in the selector.
    pub fn refresh_devices(&mut self, notify: bool) {
        if self.devices.loading {
            return;
        }
        self.devices.loading = true;
        let from = self.sdk_project();
        self.jobs
            .spawn(android::list_devices(from.clone()), move |model, result| {
                model.devices.loading = false;
                match result {
                    Ok(list) => {
                        model.devices.error = None;
                        model.devices.show(list);
                        model.restore_redirected();
                        model.follow_logcat();
                        model.follow_performance();
                    }
                    Err(e) => {
                        model.devices.list.clear();
                        model.devices.error = Some(e.to_string());
                        if notify {
                            model.toasts.error(tr!("Устройства", "Devices"), e);
                        }
                    }
                }
                // The project changed meanwhile and may use another SDK.
                let again = std::mem::take(&mut model.devices.again);
                if again || model.sdk_project() != from {
                    model.refresh_devices(notify);
                }
            });
    }

    /// Starts an emulator that is not running.
    pub fn start_emulator(&mut self, device: &Device) {
        let Some(avd) = device
            .avd
            .clone()
            .filter(|_| self.devices.booting.is_none())
        else {
            return;
        };
        self.select_device(device);
        self.devices.booting = Some((avd.clone(), None));
        let progress = self.jobs.channel(|model, event: BootEvent| {
            if let Some((_, latest)) = &mut model.devices.booting {
                *latest = Some(event);
            }
        });
        let name = device.name.clone();
        let work = android::start_avd(self.sdk_project(), avd, progress);
        self.jobs.spawn(work, move |model, result| {
            model.devices.booting = None;
            match result {
                Ok(_) => model.toasts.success(trf!(
                    "Эмулятор «{name}» запущен",
                    "Emulator “{name}” is running"
                )),
                Err(e) => model
                    .toasts
                    .error(&trf!("Эмулятор «{name}»", "Emulator “{name}”"), e),
            }
            model.refresh_devices(false);
        });
    }
}
