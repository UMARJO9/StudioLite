//! The "Device" tab: the device's screen as live video. Clicks, drags, the wheel and the
//! keyboard go to the device.

use std::time::{Duration, Instant};

use eframe::egui::{
    Align, ColorImage, CursorIcon, Event, EventFilter, Image, Key, Layout, Pos2, Rect, RichText,
    Role, Sense, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};

use super::icons;
use super::theme::{self, *};
use super::widgets::*;
use crate::model::Model;
use crate::model::mirror::State;
use crate::text::video::{self, Input};

const BAR: f32 = 42.0;
/// A press that moved less than this is a tap, not a swipe.
const TAP_SLOP: f32 = 6.0;
/// A press held this long without moving is a long press.
const LONG_PRESS: Duration = Duration::from_millis(450);
/// The wheel is passed on no more often than this.
const WHEEL_PAUSE: Duration = Duration::from_millis(140);

/// A press of the mouse on the picture, in points of the device's screen.
struct Press {
    from: Pos2,
    to: Pos2,
    /// Where it began in the window, and how far from there it has been: a tap stays close.
    origin: Pos2,
    farthest: f32,
    at: Instant,
}

#[derive(Default)]
pub struct MirrorView {
    texture: Option<TextureHandle>,
    press: Option<Press>,
    wheel: Option<Instant>,
}

impl MirrorView {
    pub fn show(&mut self, ui: &mut Ui, model: &mut Model) {
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, BG);
        let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
        ui.painter()
            .hline(bar.x_range(), bar.bottom() - 0.5, (1.0, BORDER));
        area(ui, "mirror-bar", bar.shrink2(vec2(10.0, 0.0)), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                self.bar(ui, model)
            });
        });
        let body = full.with_min_y(bar.bottom());
        area(ui, "mirror-body", body, |ui| self.body(ui, model));
    }

    fn bar(&mut self, ui: &mut Ui, model: &mut Model) {
        let state = model.mirror.state;
        if state == State::Off {
            let blocked = model.mirror_blocked();
            let start = Button::text(tr!("Показать экран", "Show screen"))
                .with_icon(icons::PLAY)
                .primary()
                .enabled(blocked.is_none());
            let hint = blocked.unwrap_or(tr!(
                "Показать экран выбранного устройства",
                "Show the screen of the selected device"
            ));
            if start.hint(ui, hint).clicked() {
                model.start_mirror();
            }
            return;
        }
        let stop = Button::text(tr!("Остановить", "Stop"))
            .with_icon(icons::SQUARE)
            .color(RED)
            .outlined()
            .busy(state == State::Starting);
        if stop
            .hint(
                ui,
                tr!("Остановить показ экрана", "Stop showing the screen"),
            )
            .clicked()
        {
            return model.stop_mirror();
        }
        let live = model.mirror.seen;
        let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        let color = if live { GREEN } else { YELLOW };
        ui.painter().circle_filled(dot.center(), 3.5, color);
        let size = model.mirror.screen.map(|(w, h)| format!(" · {w}×{h}"));
        let text = format!("{}{}", model.mirror.device, size.unwrap_or_default());
        ui.label(line(ui, &text, theme::sans(12.0), TEXT_DIM, 260.0));
        if model.mirror_is_of_another() {
            let switch = Button::text(tr!("Показать выбранное", "Show the selected one"))
                .small()
                .outlined();
            let hint = tr!(
                "В списке устройств выбрано другое. Показать его экран",
                "Another device is selected in the list. Show its screen"
            );
            if switch.hint(ui, hint).clicked() {
                return model.start_mirror();
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let again = Button::icon(
                icons::REFRESH_CW,
                tr!("Начать видео заново", "Restart the video"),
            )
            .small();
            if again
                .hint(
                    ui,
                    tr!(
                        "Начать видео заново, если картинка застыла",
                        "Restart the video if the picture is frozen"
                    ),
                )
                .clicked()
            {
                model.refresh_mirror();
            }
            ui.add_space(8.0);
            // From right to left, so the last is the leftmost.
            let keys = [
                (
                    icons::POWER,
                    tr!("Питание", "Power"),
                    tr!(
                        "Кнопка питания: погасить или разбудить экран",
                        "Power button: turn the screen off or wake it up"
                    ),
                    video::KEY_POWER,
                ),
                (
                    icons::VOLUME_2,
                    tr!("Громче", "Volume up"),
                    tr!("Громче", "Volume up"),
                    video::KEY_VOLUME_UP,
                ),
                (
                    icons::VOLUME_1,
                    tr!("Тише", "Volume down"),
                    tr!("Тише", "Volume down"),
                    video::KEY_VOLUME_DOWN,
                ),
                (
                    icons::SQUARE,
                    tr!("Недавние", "Recents"),
                    tr!("Недавние приложения", "Recent apps"),
                    video::KEY_RECENTS,
                ),
                (
                    icons::HOUSE,
                    tr!("Домой", "Home"),
                    tr!("Домой (средняя кнопка мыши)", "Home (middle mouse button)"),
                    video::KEY_HOME,
                ),
                (
                    icons::CHEVRON_LEFT,
                    tr!("Назад", "Back"),
                    tr!(
                        "Назад (правая кнопка мыши или Esc)",
                        "Back (right mouse button or Esc)"
                    ),
                    video::KEY_BACK,
                ),
            ];
            for (icon, name, hint, key) in keys {
                if Button::icon(icon, name).small().hint(ui, hint).clicked() {
                    model.mirror_input(Input::Key(key));
                }
            }
        });
    }

    fn body(&mut self, ui: &mut Ui, model: &mut Model) {
        if model.mirror.state == State::Off {
            self.texture = None;
            self.press = None;
            return match model.mirror.error.clone() {
                Some(error) => empty_state(
                    ui,
                    tr!("Показать экран не удалось.", "Could not show the screen."),
                    |ui| {
                        ui.set_max_width(460.0);
                        ui.add_space(4.0);
                        ui.label(RichText::new(error).size(12.0).color(RED));
                        ui.add_space(8.0);
                        let again = Button::text(tr!("Повторить", "Try again"))
                            .with_icon(icons::REFRESH_CW);
                        if again.outlined().show(ui).clicked() {
                            model.start_mirror();
                        }
                    },
                ),
                None => empty_state(
                    ui,
                    tr!(
                        "Экран устройства не показывается.",
                        "The device screen is not being shown."
                    ),
                    |ui| {
                        ui.set_max_width(460.0);
                        let text = tr!(
                            "Выберите телефон или эмулятор в списке устройств и нажмите \
                                «Показать экран». Картинка идёт через adb, на устройство ничего \
                                не устанавливается. Нажимать и листать можно мышью, печатать — \
                                с клавиатуры.",
                            "Choose a phone or an emulator in the device list and click \
                             “Show screen”. The picture comes over adb, nothing is \
                             installed on the device. You can tap and scroll with the mouse \
                             and type on the keyboard."
                        );
                        ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                    },
                ),
            };
        }
        if let Some(picture) = model.mirror.take_picture() {
            let size = [picture.width, picture.height];
            let image = ColorImage::from_rgba_unmultiplied(size, &picture.rgba);
            match &mut self.texture {
                Some(texture) => texture.set(image, TextureOptions::LINEAR),
                None => {
                    let texture = ui
                        .ctx()
                        .load_texture("mirror", image, TextureOptions::LINEAR);
                    self.texture = Some(texture);
                }
            }
        }
        let Some(texture) = &self.texture else {
            return empty_state(
                ui,
                tr!(
                    "Ждём видео с устройства…",
                    "Waiting for video from the device…"
                ),
                |ui| {
                    ui.set_max_width(460.0);
                    let text = tr!(
                        "Обычно это занимает секунду-две. Если экран устройства погашен, \
                            разбудите его кнопкой питания выше.",
                        "This usually takes a second or two. If the device screen is off, wake \
                     it with the power button above."
                    );
                    ui.label(RichText::new(text).size(12.0).color(TEXT_DIM));
                },
            );
        };
        let space = ui.max_rect().shrink(12.0);
        let size = texture.resolution_vec2();
        let scale = (space.size() / size).min_elem().max(0.01);
        let place = Rect::from_center_size(space.center(), size * scale);
        Image::new(texture).paint_at(ui, place);
        ui.painter().rect_stroke(
            place.expand(0.5),
            2.0,
            (1.0, BORDER),
            eframe::egui::StrokeKind::Outside,
        );
        // The device is told points of its own screen, whatever the size of the video.
        let screen = model
            .mirror
            .screen
            .unwrap_or((size.x as u32, size.y as u32));
        self.pointer(ui, model, place, screen);
    }

    fn pointer(&mut self, ui: &mut Ui, model: &mut Model, place: Rect, screen: (u32, u32)) {
        let response = ui.allocate_rect(place, Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Image, true, tr!("Экран устройства", "Device screen"))
        });
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let on_screen = |pos: Pos2| {
            let part = ((pos - place.min) / place.size()).clamp(vec2(0.0, 0.0), vec2(1.0, 1.0));
            let x = (part.x * screen.0 as f32).min(screen.0 as f32 - 1.0);
            let y = (part.y * screen.1 as f32).min(screen.1 as f32 - 1.0);
            pos2(x.max(0.0), y.max(0.0))
        };
        let point = |pos: Pos2| (pos.x as u32, pos.y as u32);
        let pointer = ui.input(|i| i.pointer.latest_pos());

        if response.secondary_clicked() {
            model.mirror_input(Input::Key(video::KEY_BACK));
        }
        if response.middle_clicked() {
            model.mirror_input(Input::Key(video::KEY_HOME));
        }
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        if pressed
            && response.contains_pointer()
            && let Some(pos) = pointer
        {
            response.request_focus();
            // Where the button went down, even if the pointer has moved on within the frame.
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
            self.press = Some(Press {
                from: on_screen(origin),
                to: on_screen(pos),
                origin,
                farthest: 0.0,
                at: Instant::now(),
            });
        }
        if let (Some(press), Some(pos)) = (&mut self.press, pointer) {
            press.to = on_screen(pos);
            press.farthest = press.farthest.max(press.origin.distance(pos));
        }
        let released = ui.input(|i| !i.pointer.primary_down());
        if released && let Some(press) = self.press.take() {
            let held = press.at.elapsed();
            let input = if press.farthest >= TAP_SLOP {
                let ms = held.as_millis().clamp(60, 3000) as u32;
                Input::Swipe(point(press.from), point(press.to), ms)
            } else if held >= LONG_PRESS {
                let ms = held.as_millis().min(3000) as u32;
                Input::Swipe(point(press.from), point(press.from), ms)
            } else {
                Input::Tap(press.from.x as u32, press.from.y as u32)
            };
            model.mirror_input(input);
        }

        // The wheel moves the content as a finger would: down the wheel, up the finger.
        let wheel = ui.input(|i| i.smooth_scroll_delta);
        let rested = self.wheel.is_none_or(|at| at.elapsed() >= WHEEL_PAUSE);
        if response.contains_pointer()
            && wheel.length() > 1.0
            && rested
            && let Some(pos) = pointer
        {
            self.wheel = Some(Instant::now());
            let from = on_screen(pos);
            // A third of the screen at a time, along the stronger direction only.
            let step = match wheel.y.abs() >= wheel.x.abs() {
                true => vec2(0.0, wheel.y.signum() * screen.1 as f32 * 0.3),
                false => vec2(wheel.x.signum() * screen.0 as f32 * 0.3, 0.0),
            };
            let limit = vec2(screen.0 as f32 - 1.0, screen.1 as f32 - 1.0);
            let to = (from + step).clamp(Pos2::ZERO, limit.to_pos2());
            model.mirror_input(Input::Swipe(point(from), point(to), 120));
        }

        if response.has_focus() {
            self.keyboard(ui, model, &response);
        }
    }

    fn keyboard(&mut self, ui: &mut Ui, model: &mut Model, response: &eframe::egui::Response) {
        // Keys that would otherwise move the focus away go to the device.
        let filter = EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
        let events = ui.input(|i| i.events.clone());
        for event in events {
            let input = match event {
                Event::Text(text) | Event::Paste(text) => Input::Text(text),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.command && !modifiers.alt => {
                    let code = match key {
                        Key::Enter => video::KEY_ENTER,
                        Key::Backspace => video::KEY_BACKSPACE,
                        Key::Delete => video::KEY_DELETE,
                        Key::Tab => video::KEY_TAB,
                        Key::Escape => video::KEY_BACK,
                        Key::ArrowUp => video::KEY_UP,
                        Key::ArrowDown => video::KEY_DOWN,
                        Key::ArrowLeft => video::KEY_LEFT,
                        Key::ArrowRight => video::KEY_RIGHT,
                        _ => continue,
                    };
                    Input::Key(code)
                }
                _ => continue,
            };
            model.mirror_input(input);
        }
    }
}
