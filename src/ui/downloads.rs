//! Pages of the settings window with what can be downloaded.

use eframe::egui::{
    Align, Label, Layout, ProgressBar, RichText, Role, ScrollArea, Sense, Spinner, Ui, WidgetInfo,
    vec2,
};

use super::icons;
use super::theme::{self, *};
use super::viewer::size_text;
use super::widgets::*;
use crate::backend::downloads::Progress;
use crate::backend::paths::Place;
use crate::model::Model;
use crate::model::downloads::{List, Page, java_id};
use crate::text::downloads::{GROUPS, Jdk, Package};
use crate::text::versions::needed_gradle;

/// How many of a group are shown at first.
const FEW: usize = 4;
const FEW_VERSIONS: usize = 15;

pub fn pages() -> [(Page, &'static str); 5] {
    [
        (Page::Paths, tr!("Основные", "General")),
        (Page::Sdk, "Android SDK"),
        (Page::Java, "Java"),
        (Page::Gradle, "Gradle"),
        (Page::Plugin, tr!("Плагин Android", "Android plugin")),
    ]
}

pub fn show(ui: &mut Ui, model: &mut Model, height: f32) {
    if model.downloads.consent.is_some() {
        return license(ui, model, height);
    }
    ScrollArea::vertical()
        .id_salt(model.settings_window.page as u8)
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            eframe::egui::Frame::new().inner_margin(16).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match model.settings_window.page {
                    Page::Paths => {}
                    Page::Sdk => sdk(ui, model),
                    Page::Java => java(ui, model),
                    Page::Gradle => gradle(ui, model),
                    Page::Plugin => plugin(ui, model),
                }
            });
        });
}

fn dim(ui: &mut Ui, text: &str) {
    let text = RichText::new(text).size(12.0).color(TEXT_DIM);
    ui.add(Label::new(text).wrap());
}

fn title(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(text)
            .font(theme::bold(13.0))
            .color(TEXT_BRIGHT),
    );
}

/// Shows why there is no list. Returns whether to ask for it again.
fn waiting<T>(ui: &mut Ui, list: &List<T>) -> bool {
    match list {
        List::Ready(_) => false,
        List::Unknown | List::Loading => {
            ui.horizontal(|ui| {
                ui.add(Spinner::new().size(14.0));
                dim(ui, tr!("Получаем список…", "Getting the list…"));
            });
            false
        }
        List::Failed(e) => {
            ui.add(Label::new(RichText::new(e).color(RED)).wrap());
            Button::text(tr!("Повторить", "Try again"))
                .with_icon(icons::REFRESH_CW)
                .outlined()
                .show(ui)
                .clicked()
        }
    }
}

/// A line of a list: texts at the left, `add` puts buttons at the right.
fn row<R>(ui: &mut Ui, name: &str, detail: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), 28.0);
    let layout = Layout::right_to_left(Align::Center);
    let row = ui.allocate_ui_with_layout(size, layout, |ui| {
        let result = add(ui);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.label(RichText::new(name).size(12.5));
            let detail = RichText::new(detail).size(11.0).color(TEXT_DIM);
            ui.add(Label::new(detail).truncate());
        });
        result
    });
    row.inner
}

fn mark(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(GREEN));
    let icon = RichText::new(icons::CIRCLE_CHECK).font(theme::icon_font(12.0));
    ui.label(icon.color(GREEN));
}

/// The progress of a download and a button that stops it. Returns whether it was pressed.
fn progress(ui: &mut Ui, name: &str, progress: Progress, size: u64) -> bool {
    let stop = trf!("Отменить: {name}", "Cancel: {name}");
    let stop = Button::icon(icons::X, &stop).small();
    let stop = stop.hint(ui, tr!("Отменить", "Cancel")).clicked();
    let (part, text) = match progress {
        Progress::Loaded(loaded) => {
            let part = loaded as f32 / size.max(1) as f32;
            (part, format!("{:.0}%", part * 100.0))
        }
        Progress::Unpacking => (1.0, tr!("распаковка…", "unpacking…").to_string()),
    };
    let bar = ProgressBar::new(part)
        .desired_width(130.0)
        .desired_height(16.0)
        .text(RichText::new(text).size(11.0));
    ui.add(bar);
    stop
}

fn show_all(ui: &mut Ui, model: &mut Model, group: &str, count: usize) {
    let text = trf!("Показать все ({count})", "Show all ({count})");
    if Button::text(&text).small().show(ui).clicked() {
        model.downloads.expanded.insert(group.into());
    }
}

// --- the SDK ----------------------------------------------------------------------------------

fn group_name(group: &str) -> &'static str {
    match group {
        "platform-tools" => tr!("Инструменты", "Tools"),
        "platforms" => tr!("Платформы Android", "Android platforms"),
        "build-tools" => "Build Tools",
        "ndk" => tr!("NDK — код на C и C++", "NDK: C and C++ code"),
        "cmake" => "CMake",
        _ => "",
    }
}

fn sdk(ui: &mut Ui, model: &mut Model) {
    if waiting(ui, &model.downloads.sdk) {
        model.reload_downloads();
    }
    let List::Ready(catalog) = &model.downloads.sdk else {
        return;
    };
    let packages = catalog.packages.clone();
    let Some(root) = model.sdk_folder() else {
        let text = if model.settings_window.checking {
            tr!("проверяем…", "checking…")
        } else {
            tr!(
                "Папка SDK на странице «Основные» указана неверно.",
                "The SDK folder on the “General” page is wrong."
            )
        };
        return dim(ui, text);
    };
    let root = root.display();
    dim(
        ui,
        &trf!("Устанавливается в {root}", "Installed into {root}"),
    );
    for group in GROUPS {
        let all: Vec<&Package> = packages.iter().filter(|p| p.group() == group).collect();
        let name = group_name(group);
        if !name.is_empty() && !all.is_empty() {
            title(ui, name);
        }
        let expanded = model.downloads.expanded.contains(group);
        for (index, package) in all.iter().enumerate() {
            let is_installed = model.downloads.installed.as_ref();
            let is_installed =
                is_installed.is_some_and(|i| i.revisions.contains_key(&package.path));
            let running = model.downloads.running.contains_key(&package.path);
            if expanded || index < FEW || is_installed || running {
                package_row(ui, model, package);
            }
        }
        if !expanded && all.len() > FEW {
            show_all(ui, model, group, all.len());
        }
    }
}

fn package_row(ui: &mut Ui, model: &mut Model, package: &Package) {
    let name = package.name.trim_start_matches("Android SDK ");
    let size = size_text(package.archive.size);
    let detail = format!("{} · {size}", package.revision);
    row(ui, name, &detail, |ui| {
        if let Some(running) = model.downloads.running.get(&package.path) {
            if progress(ui, name, running.progress, package.archive.size) {
                model.cancel_download(&package.path);
            }
            return;
        }
        let Some(installed) = &model.downloads.installed else {
            return;
        };
        let known = installed.revisions.get(&package.path).cloned();
        let (label, word) = match &known {
            None => (
                trf!("Скачать: {name}", "Download: {name}"),
                tr!("Скачать", "Download"),
            ),
            // `36` and `36.0.0` are the same.
            Some(known) if same_revision(known, &package.revision) => {
                return mark(ui, tr!("установлено", "installed"));
            }
            Some(_) => (
                trf!("Обновить: {name}", "Update: {name}"),
                tr!("Обновить", "Update"),
            ),
        };
        if named(ui, word, &label) {
            model.download_package(package);
        }
        if let Some(known) = known {
            dim(ui, &trf!("сейчас {known}", "now {known}"));
        }
    });
}

fn same_revision(a: &str, b: &str) -> bool {
    let trim = |text: &str| {
        let mut text = text.to_string();
        while let Some(rest) = text.strip_suffix(".0") {
            text.truncate(rest.len());
        }
        text
    };
    a.is_empty() || trim(a) == trim(b)
}

/// A button whose short text is explained to those who do not see the line it is in.
fn named(ui: &mut Ui, text: &str, name: &str) -> bool {
    let button = Button::text(text).with_icon(icons::DOWNLOAD);
    let response = button.small().outlined().show(ui);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    response.clicked()
}

fn license(ui: &mut Ui, model: &mut Model, height: f32) {
    let Some(package) = model.downloads.consent.clone() else {
        return;
    };
    let List::Ready(catalog) = &model.downloads.sdk else {
        return;
    };
    let license = catalog.licenses.get(&package.license);
    let text = license.map(|license| license.text.clone());
    let mut answer = None;
    eframe::egui::Frame::new().inner_margin(16).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let name = &package.name;
        let heading = trf!("Лицензия Google: {name}", "Google's license: {name}");
        title(ui, &heading);
        dim(
            ui,
            tr!(
                "Чтобы скачать этот компонент, нужно принять его лицензию.",
                "To download this component, its license has to be accepted."
            ),
        );
        ScrollArea::vertical()
            .max_height(height - 130.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                dim(ui, text.as_deref().unwrap_or_default());
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let accept = tr!("Принимаю, скачать", "Accept and download");
            if Button::text(accept).primary().show(ui).clicked() {
                answer = Some(true);
            }
            let refuse = tr!("Не принимаю", "Decline");
            if Button::text(refuse).outlined().show(ui).clicked() {
                answer = Some(false);
            }
        });
    });
    match answer {
        Some(true) => model.accept_license(),
        Some(false) => model.downloads.consent = None,
        None => {}
    }
}

// --- Java -------------------------------------------------------------------------------------

fn java(ui: &mut Ui, model: &mut Model) {
    dim(
        ui,
        tr!(
            "Gradle собирает проект с помощью JDK. Выбранный попадёт в поле «JDK (Java)» и начнёт \
             работать после кнопки «Сохранить».",
            "Gradle builds the project with a JDK. The chosen one is put into the “JDK (Java)” \
             field and is used after “Save”."
        ),
    );
    let local = model.downloads.local.clone().unwrap_or_default();
    if !local.is_empty() {
        title(ui, tr!("На этом компьютере", "On this computer"));
    }
    let chosen = model.settings_window.draft.get(&Place::Java).cloned();
    for jdk in &local {
        let path = jdk.home.display().to_string();
        row(ui, &format!("Java {}", jdk.version), &path, |ui| {
            if chosen.as_ref() == Some(&path) {
                return mark(ui, tr!("выбрана", "chosen"));
            }
            let button = Button::text(tr!("Выбрать", "Choose")).small().outlined();
            let response = button.show(ui);
            let name = trf!("Выбрать: {path}", "Choose: {path}");
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
            if response.clicked() {
                model.choose_java(&jdk.home);
            }
        });
    }
    title(
        ui,
        tr!("Скачать Eclipse Temurin", "Download Eclipse Temurin"),
    );
    if waiting(ui, &model.downloads.java) {
        model.reload_downloads();
    }
    let List::Ready(list) = &model.downloads.java else {
        return;
    };
    for jdk in list.clone() {
        java_row(ui, model, &jdk);
    }
}

fn java_row(ui: &mut Ui, model: &mut Model, jdk: &Jdk) {
    let name = format!("Java {}", jdk.major);
    let detail = format!("{} · {}", jdk.version, size_text(jdk.archive.size));
    row(ui, &name, &detail, |ui| {
        let id = java_id(jdk);
        if let Some(running) = model.downloads.running.get(&id) {
            if progress(ui, &name, running.progress, jdk.archive.size) {
                model.cancel_download(&id);
            }
            return;
        }
        let label = trf!("Скачать: {name}", "Download: {name}");
        if named(ui, tr!("Скачать", "Download"), &label) {
            model.download_java(jdk);
        }
    });
}

// --- the project ------------------------------------------------------------------------------

fn gradle(ui: &mut Ui, model: &mut Model) {
    let current = match model.project_versions() {
        Some(versions) => versions.gradle.as_ref().map(|w| w.version.clone()),
        None => return no_project(ui, model),
    };
    let plugin = model.project_versions().and_then(|v| v.plugin.clone());
    let Some(current) = current else {
        let text = tr!(
            "В проекте нет gradle/wrapper/gradle-wrapper.properties с версией Gradle.",
            "The project has no gradle/wrapper/gradle-wrapper.properties with a version of Gradle."
        );
        return dim(ui, text);
    };
    dim(
        ui,
        tr!(
            "Версия записывается в gradle-wrapper.properties. Сам Gradle скачается при следующей \
             сборке или сразу, по кнопке.",
            "The version is written to gradle-wrapper.properties. Gradle itself is downloaded by \
             the next build, or at once with the button."
        ),
    );
    if let Some(plugin) = plugin
        && let Some(needed) = needed_gradle(&plugin)
    {
        dim(
            ui,
            &trf!(
                "Плагину Android {plugin} нужен Gradle {needed} или новее.",
                "Android plugin {plugin} needs Gradle {needed} or newer."
            ),
        );
    }
    now(ui, model, &current);
    if waiting(ui, &model.downloads.gradle) {
        model.reload_downloads();
    }
    let List::Ready(list) = &model.downloads.gradle else {
        return;
    };
    let chosen = versions(ui, model, "gradle", &list.clone(), &current, |_| {
        String::new()
    });
    if let Some(version) = chosen {
        model.use_gradle(&version);
    }
}

fn plugin(ui: &mut Ui, model: &mut Model) {
    let current = match model.project_versions() {
        Some(versions) => versions.plugin.clone(),
        None => return no_project(ui, model),
    };
    let Some(current) = current else {
        let text = tr!(
            "Версия плагина Android не найдена ни в gradle/libs.versions.toml, ни в build.gradle, \
             ни в settings.gradle. Если она задана переменной, её нужно менять вручную.",
            "The version of the Android plugin is neither in gradle/libs.versions.toml nor in \
             build.gradle or settings.gradle. If a variable holds it, change it by hand."
        );
        return dim(ui, text);
    };
    dim(
        ui,
        tr!(
            "Версия записывается в файлы проекта. Сам плагин Gradle скачает при следующей сборке \
             или сразу, по кнопке.",
            "The version is written to the files of the project. Gradle downloads the plugin with \
             the next build, or at once with the button."
        ),
    );
    now(ui, model, &current);
    if waiting(ui, &model.downloads.plugin) {
        model.reload_downloads();
    }
    let List::Ready(list) = &model.downloads.plugin else {
        return;
    };
    let detail = |version: &str| match needed_gradle(version) {
        Some(needed) => trf!("нужен Gradle {needed}+", "needs Gradle {needed}+"),
        None => String::new(),
    };
    let chosen = versions(ui, model, "plugin", &list.clone(), &current, detail);
    if let Some(version) = chosen {
        model.use_plugin(&version);
    }
}

fn no_project(ui: &mut Ui, model: &Model) {
    let text = match model.project.path() {
        Some(_) => tr!("Читаем файлы проекта…", "Reading the files of the project…"),
        None => tr!(
            "Эта версия хранится в проекте. Сначала откройте проект.",
            "This version is kept in the project. Open a project first."
        ),
    };
    dim(ui, text);
}

/// What the project has now, and a button that downloads it.
fn now(ui: &mut Ui, model: &mut Model, version: &str) {
    ui.add_space(6.0);
    let blocked = model.fetch_blocked();
    row(
        ui,
        &trf!("Сейчас: {version}", "Now: {version}"),
        "",
        |ui| {
            let button = Button::text(tr!("Скачать сейчас", "Download now"))
                .with_icon(icons::DOWNLOAD)
                .small()
                .outlined()
                .enabled(blocked.is_none());
            let hint = blocked.as_deref().unwrap_or(tr!(
                "Запустить Gradle, чтобы он скачал эту версию",
                "Start Gradle so that it downloads this version"
            ));
            if button.hint(ui, hint).clicked() {
                model.fetch_version();
            }
        },
    );
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, (1.0, BORDER));
}

/// Returns the version that was pressed.
fn versions(
    ui: &mut Ui,
    model: &mut Model,
    group: &str,
    list: &[String],
    current: &str,
    detail: impl Fn(&str) -> String,
) -> Option<String> {
    let expanded = model.downloads.expanded.contains(group);
    let count = if expanded { list.len() } else { FEW_VERSIONS };
    let mut chosen = None;
    for version in list.iter().take(count) {
        row(ui, version, &detail(version), |ui| {
            if version == current {
                return mark(ui, tr!("в проекте", "in the project"));
            }
            let response = Button::text(tr!("Применить", "Use"))
                .small()
                .outlined()
                .show(ui);
            let name = trf!("Применить: {version}", "Use: {version}");
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
            if response.clicked() {
                chosen = Some(version.clone());
            }
        });
    }
    if list.len() > count {
        show_all(ui, model, group, list.len());
    }
    chosen
}
