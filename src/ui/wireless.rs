//! The window that adds a phone over Wi-Fi: a QR code, a pairing code or an address.

use eframe::egui::{
    Align, Color32, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, Rect, Response,
    RichText, Role, Sense, TextEdit, Ui, WidgetInfo, vec2,
};
use qrcodegen::{QrCode, QrCodeEcc};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::wireless::Way;

const WIDTH: f32 = 560.0;
const HEIGHT: f32 = 268.0;
const PICTURE: f32 = 246.0;

fn ways() -> [(Way, &'static str); 3] {
    [
        (Way::Qr, tr!("QR-код", "QR code")),
        (Way::Code, tr!("Код сопряжения", "Pairing code")),
        (Way::Address, tr!("По адресу", "By address")),
    ]
}

pub fn show(ui: &mut Ui, model: &mut Model) {
    if !model.wireless.open {
        return;
    }
    let screen = ui.ctx().content_rect();
    let frame = Frame::popup(ui.style()).inner_margin(Margin::ZERO);
    let modal = Modal::new(Id::unique("wireless")).frame(frame);
    let modal = modal.show(ui.ctx(), |ui| {
        ui.set_width(WIDTH.min(screen.width() - 40.0));
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let mut close = false;
        let margin = Margin {
            left: 16,
            right: 10,
            top: 12,
            bottom: 6,
        };
        Frame::new().inner_margin(margin).show(ui, |ui| {
            ui.horizontal(|ui| {
                let title = RichText::new(tr!(
                    "Подключить телефон по Wi‑Fi",
                    "Connect a phone over Wi‑Fi"
                ));
                ui.label(title.font(theme::bold(16.0)).color(TEXT_BRIGHT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let button = Button::icon(
                        icons::X,
                        tr!("Закрыть окно Wi‑Fi", "Close the Wi‑Fi window"),
                    )
                    .small();
                    close = button.hint(ui, tr!("Закрыть", "Close")).clicked();
                });
            });
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(8.0);
            for (way, title) in ways() {
                let window = &mut model.wireless;
                if page_tab(ui, title, window.way == way) && window.way != way {
                    window.way = way;
                    if !window.busy {
                        window.error = None;
                    }
                }
            }
        });
        let y = ui.min_rect().bottom();
        ui.painter()
            .hline(ui.max_rect().x_range(), y, (1.0, BORDER));
        Frame::new().inner_margin(16).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(HEIGHT);
            match model.wireless.way {
                Way::Qr => qr(ui, model),
                Way::Code => code(ui, model),
                Way::Address => address(ui, model),
            }
        });
        close
    });
    // The window is placed by its former size, which is not known at first.
    let shift = modal.response.rect.center() - screen.center();
    if shift.length() > 1.0 {
        ui.ctx().request_repaint();
    }
    let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if modal.inner || escape {
        model.close_wireless();
    }
}

fn dim(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).size(12.0).color(TEXT_DIM);
    ui.add(Label::new(text).wrap());
}

fn steps(ui: &mut Ui, steps: &[&str]) {
    for (index, step) in steps.iter().enumerate() {
        ui.horizontal_top(|ui| {
            let number = RichText::new(format!("{}.", index + 1)).color(TEXT_DIM);
            ui.label(number.size(12.5));
            ui.add(Label::new(RichText::new(*step).size(12.5)).wrap());
        });
    }
}

/// What is going on, or what has gone wrong.
fn status(ui: &mut Ui, model: &Model, waiting: &str) {
    let window = &model.wireless;
    let search = match &window.found {
        Some(Err(error)) => Some(error),
        _ => None,
    };
    let (text, color, busy) = if window.busy {
        (
            tr!("Подключаем телефон…", "Connecting the phone…").to_string(),
            TEXT,
            true,
        )
    } else if let Some(error) = &window.error {
        (error.clone(), RED, false)
    } else if let Some(error) = search {
        let text = trf!(
            "Поиск в сети не работает: {error}. Введите адрес с экрана телефона вручную или \
             обновите Android SDK Platform-Tools.",
            "Searching the network does not work: {error}. Enter the address from the \
                 phone's screen yourself or update Android SDK Platform-Tools."
        );
        (text, YELLOW, false)
    } else if waiting.is_empty() {
        return;
    } else {
        (waiting.to_string(), TEXT_DIM, true)
    };
    ui.horizontal_top(|ui| {
        if busy {
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
            draw_spinner(ui, rect.center(), 13.0, ACCENT);
        }
        ui.add(Label::new(RichText::new(text).size(12.0).color(color)).wrap());
    });
}

fn qr(ui: &mut Ui, model: &mut Model) {
    let mut renew = false;
    ui.horizontal_top(|ui| {
        let size = vec2(PICTURE, PICTURE);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        let picture =
            model.wireless.invitation.as_ref().and_then(|invitation| {
                QrCode::encode_text(&invitation.text(), QrCodeEcc::Medium).ok()
            });
        match picture {
            Some(code) => {
                let label = tr!("QR-код для подключения",
                    "QR code for connecting");
                response.widget_info(|| WidgetInfo::labeled(Role::Image, true, label));
                draw_code(ui, rect, &code);
            }
            None => {
                ui.painter().rect_filled(rect, 8.0, BG_INPUT);
                if model.wireless.busy {
                    draw_spinner(ui, rect.center(), 34.0, ACCENT);
                } else {
                    let slot = Rect::from_center_size(rect.center(), vec2(PICTURE, 30.0));
                    area(ui, "renew-code", slot, |ui| {
                        ui.vertical_centered(|ui| {
                            let button = Button::text(tr!("Новый QR-код",
                                "New QR code")).with_icon(icons::REFRESH_CW);
                            renew = button.primary().show(ui).clicked();
                        });
                    });
                }
            }
        }
        ui.add_space(10.0);
        ui.vertical(|ui| {
            steps(
                ui,
                &[
                    tr!("На телефоне (Android 11 и новее) откройте «Настройки» → «Для разработчиков» \
                     → «Отладка по Wi‑Fi» и включите её.",
                        "On the phone (Android 11 or newer), open Settings → Developer \
                         options → Wireless debugging and turn it on."),
                    tr!("Нажмите «Подключить устройство с помощью QR‑кода».",
                        "Tap “Pair device with QR code”."),
                    tr!("Наведите камеру на этот код.",
                        "Point the camera at this code."),
                ],
            );
            ui.add_space(4.0);
            dim(
                ui,
                tr!("Телефон и компьютер должны быть в одной сети Wi‑Fi. Если телефон не находится, \
                 отключите VPN.",
                    "The phone and the computer must be on the same Wi‑Fi network. If the \
                     phone is not found, turn off the VPN."),
            );
            ui.add_space(4.0);
            status(ui, model, tr!("Ждём, когда телефон считает код…",
                "Waiting for the phone to scan the code…"));
        });
    });
    if renew {
        model.renew_invitation();
    }
}

/// Dark on white whatever the theme: not every camera reads the opposite.
fn draw_code(ui: &Ui, rect: Rect, code: &QrCode) {
    ui.painter().rect_filled(rect, 8.0, Color32::WHITE);
    // Whole pixels, or thin light lines would show between the squares.
    let scale = ui.ctx().pixels_per_point();
    // Four empty squares around are a part of the standard.
    let count = code.size() + 8;
    let cell = (rect.width() * scale / count as f32).floor() / scale;
    let start = rect.center() - vec2(1.0, 1.0) * (cell * code.size() as f32 / 2.0);
    let start = (start.to_vec2() * scale).round() / scale;
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                let corner = (start + vec2(x as f32, y as f32) * cell).to_pos2();
                let square = Rect::from_min_size(corner, vec2(cell, cell));
                ui.painter().rect_filled(square, 0.0, Color32::BLACK);
            }
        }
    }
}

fn field(ui: &mut Ui, name: &str, hint: &str, width: f32, text: &mut String) -> Response {
    ui.vertical(|ui| {
        let label = ui.label(RichText::new(name).size(12.0).color(TEXT_BRIGHT));
        let edit = TextEdit::singleline(text)
            .hint_text(hint)
            .margin(vec2(7.0, 5.0))
            .desired_width(width);
        ui.add(edit).labelled_by(label.id)
    })
    .inner
}

/// Enter in one of the fields does the same as the button.
fn entered(ui: &Ui, field: &Response) -> bool {
    field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

fn code(ui: &mut Ui, model: &mut Model) {
    steps(
        ui,
        &[
            tr!(
                "На телефоне откройте «Настройки» → «Для разработчиков» → «Отладка по Wi‑Fi».",
                "On the phone, open Settings → Developer options → Wireless debugging."
            ),
            tr!(
                "Нажмите «Подключить устройство с помощью кода подключения». Не закрывайте это окно \
             на телефоне.",
                "Tap “Pair device with pairing code”. Do not close this window on the phone."
            ),
        ],
    );
    ui.add_space(4.0);
    let window = &mut model.wireless;
    let phones: Vec<_> = window.waiting().cloned().collect();
    for phone in &phones {
        let row = MenuRow {
            icon: Some(icons::SMARTPHONE),
            checked: window.address == phone.address,
            hint: &phone.address,
            ..MenuRow::new(phone_name(&phone.name))
        };
        if row.show(ui).clicked() {
            window.address.clone_from(&phone.address);
        }
    }
    let mut go = false;
    ui.horizontal(|ui| {
        let hint = "192.168.1.86:37313";
        let address = field(
            ui,
            tr!("Адрес и порт", "Address and port"),
            hint,
            210.0,
            &mut window.address,
        );
        let code = field(
            ui,
            tr!("Код из 6 цифр", "6-digit code"),
            "123456",
            110.0,
            &mut window.code,
        );
        go = entered(ui, &address) || entered(ui, &code);
    });
    let ready = !window.address.trim().is_empty() && !window.code.trim().is_empty();
    ui.add_space(2.0);
    let button = Button::text(tr!("Подключить", "Connect")).primary();
    go |= button
        .busy(window.busy)
        .enabled(ready && !window.busy)
        .show(ui)
        .clicked();
    ui.add_space(2.0);
    let waiting = match phones.is_empty() {
        true => tr!(
            "Ищем телефон в сети. Адрес можно ввести и самому: он показан рядом с кодом.",
            "Looking for the phone on the network. You can also enter the address yourself: \
             it is shown next to the code."
        ),
        false => "",
    };
    status(ui, model, waiting);
    if go && ready {
        model.pair_with_code();
    }
}

fn address(ui: &mut Ui, model: &mut Model) {
    dim(
        ui,
        tr!(
            "Для телефона, который уже подключали к этому компьютеру. Адрес и порт показаны на \
         экране «Отладка по Wi‑Fi».",
            "For a phone that has been connected to this computer before. The address and \
             port are shown on the “Wireless debugging” screen."
        ),
    );
    dim(
        ui,
        tr!(
            "На Android 10 и старше отладку по Wi‑Fi сначала включают по кабелю командой \
         adb tcpip 5555, порт тогда можно не писать.",
            "On Android 10 and older, wireless debugging is first turned on over a cable \
             with the command adb tcpip 5555; the port can then be left out."
        ),
    );
    ui.add_space(4.0);
    let window = &mut model.wireless;
    let hint = "192.168.1.86:39149";
    let edit = field(
        ui,
        tr!("Адрес телефона", "Phone address"),
        hint,
        260.0,
        &mut window.connect_to,
    );
    let ready = !window.connect_to.trim().is_empty() && !window.busy;
    ui.add_space(2.0);
    let button = Button::text(tr!("Подключить", "Connect"))
        .primary()
        .busy(window.busy);
    let go = button.enabled(ready).show(ui).clicked() || entered(ui, &edit);
    ui.add_space(2.0);
    if model.wireless.busy || model.wireless.error.is_some() {
        status(ui, model, "");
    }
    if go && ready {
        model.connect_by_address();
    }
}

/// `R58M123ABC` of `adb-R58M123ABC-vWgJpq`
pub fn phone_name(service: &str) -> &str {
    let name = service.strip_prefix("adb-").unwrap_or(service);
    name.split_once('-').map_or(name, |(serial, _)| serial)
}
