//! The window that adds a phone over Wi-Fi.

use std::sync::Arc;

use super::Model;
use crate::backend::android::Device;
use crate::backend::error::AppResult;
use crate::backend::process::TaskHandle;
use crate::backend::wireless::{self, Invitation, Service, ServiceKind};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    #[default]
    Qr,
    Code,
    Address,
}

#[derive(Default)]
pub struct Wireless {
    pub open: bool,
    pub way: Way,
    /// Typed by the user.
    pub address: String,
    /// What was put into `address` for the user.
    suggested: String,
    pub code: String,
    pub connect_to: String,
    pub invitation: Option<Invitation>,
    /// Phones seen in the network, or why they are not looked for.
    pub found: Option<Result<Vec<Service>, String>>,
    /// Pairing or connecting.
    pub busy: bool,
    pub error: Option<String>,
    /// Stops the search; also tells apart the windows opened one after another.
    search: Option<Arc<TaskHandle>>,
}

impl Wireless {
    /// Phones that show a code on their screens.
    pub fn waiting(&self) -> impl Iterator<Item = &Service> {
        let found = self.found.iter().flatten().flatten();
        found.filter(|service| {
            // The others have scanned a picture, here or in another program.
            service.kind == ServiceKind::Pairing && !service.name.starts_with("studio-")
        })
    }
}

impl Model {
    pub fn open_wireless(&mut self) {
        self.close_wireless();
        let search = Arc::new(TaskHandle::default());
        self.wireless = Wireless {
            open: true,
            search: Some(search.clone()),
            ..Default::default()
        };
        self.renew_invitation();
        let current = search.clone();
        let found = self.jobs.channel(move |model, found| {
            if model.wireless.is_current(&current) {
                model.phones_found(found);
            }
        });
        let work = wireless::watch(self.sdk_project(), search, found);
        self.jobs.spawn(work, |_, ()| {});
    }

    pub fn close_wireless(&mut self) {
        if let Some(search) = std::mem::take(&mut self.wireless).search {
            search.cancel();
        }
    }

    /// A new QR code: the former one works only once.
    pub fn renew_invitation(&mut self) {
        self.wireless.error = None;
        match Invitation::new() {
            Ok(invitation) => self.wireless.invitation = Some(invitation),
            Err(e) => self.wireless.error = Some(e.to_string()),
        }
    }

    fn phones_found(&mut self, found: Result<Vec<Service>, String>) {
        let window = &mut self.wireless;
        window.found = Some(found);
        let waiting: Vec<_> = window.waiting().map(|s| s.address.clone()).collect();
        // The only phone there is needs no choice. It has a new port each time it shows a code.
        if window.address == window.suggested
            && !waiting.contains(&window.address)
            && let [address] = waiting.as_slice()
        {
            window.address.clone_from(address);
            window.suggested.clone_from(address);
        }
        if window.busy {
            return;
        }
        // The phone has scanned the picture.
        let scanned = window.invitation.as_ref().and_then(|invitation| {
            let mut services = window.found.iter().flatten().flatten();
            let service = services
                .find(|s| s.kind == ServiceKind::Pairing && s.name == invitation.service)?;
            Some((service.address.clone(), invitation.password.clone()))
        });
        if let Some((address, password)) = scanned {
            // It is not to be tried again if it fails.
            window.invitation = None;
            let work = wireless::pair(self.sdk_project(), address, password);
            self.add_phone(work);
        }
    }

    pub fn pair_with_code(&mut self) {
        let window = &mut self.wireless;
        let address = match wireless::address(&window.address, None) {
            Ok(address) => address,
            Err(text) => return window.error = Some(text.into()),
        };
        let Some(code) = wireless::code(&window.code) else {
            window.error = Some(tr!("Код состоит из шести цифр", "The code has six digits").into());
            return;
        };
        let work = wireless::pair(self.sdk_project(), address, code);
        self.add_phone(work);
    }

    pub fn connect_by_address(&mut self) {
        match wireless::address(&self.wireless.connect_to, Some(5555)) {
            Ok(address) => {
                let work = wireless::connect(self.sdk_project(), address);
                self.add_phone(work);
            }
            Err(text) => self.wireless.error = Some(text.into()),
        }
    }

    fn add_phone(&mut self, work: impl Future<Output = AppResult<Device>> + Send + 'static) {
        let window = &mut self.wireless;
        let Some(search) = window.search.clone().filter(|_| !window.busy) else {
            return;
        };
        window.busy = true;
        window.error = None;
        self.jobs.spawn(work, move |model, result| {
            let current = model.wireless.is_current(&search);
            match result {
                Ok(device) => {
                    let text = trf!(
                        "«{}» подключён по Wi‑Fi",
                        "“{}” is connected over Wi‑Fi",
                        device.name
                    );
                    model.toasts.success(text);
                    if current {
                        model.close_wireless();
                        model.select_device(&device);
                    }
                    model.refresh_devices_anew();
                }
                Err(e) if current => {
                    model.wireless.busy = false;
                    model.wireless.code.clear();
                    model.wireless.error = Some(e.to_string());
                }
                // The window was closed, so nobody waits for this phone.
                Err(_) => {}
            }
        });
    }
}

impl Wireless {
    fn is_current(&self, search: &Arc<TaskHandle>) -> bool {
        self.search.as_ref().is_some_and(|s| Arc::ptr_eq(s, search))
    }
}
