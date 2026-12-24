// No console window next to the program on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{IconData, ViewportBuilder};
use studiolite::model::Model;
use studiolite::storage;
use studiolite::ui::{App, theme};

fn icon() -> IconData {
    let png = include_bytes!("../assets/icon/128x128@2x.png");
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

fn main() -> eframe::Result {
    // Two threads are plenty: nearly all the work is waiting for other programs.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("could not start background threads");
    let handle = runtime.handle().clone();

    let viewport = ViewportBuilder::default()
        .with_title("StudioLite")
        .with_app_id("studiolite")
        .with_icon(icon())
        .with_inner_size(theme::WINDOW_SIZE)
        .with_min_inner_size(theme::MIN_WINDOW_SIZE);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "StudioLite",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let mut model = Model::new(&storage::data_dir(), handle, move || ctx.request_repaint());
            model.start();
            Ok(Box::new(App::new(model)))
        }),
    );
    runtime.shutdown_background();
    result
}
