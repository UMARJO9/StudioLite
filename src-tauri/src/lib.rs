mod commands;
mod config;
mod error;

use tauri::Manager;

use commands::{android, chat, fs, git, gradle, process, sdk};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(process::TaskState::default())
        .manage(chat::ChatState::default())
        .invoke_handler(tauri::generate_handler![
            fs::open_project,
            fs::read_dir,
            fs::read_file,
            fs::open_in_system,
            fs::reveal_in_file_manager,
            git::git_branch,
            git::git_status,
            git::git_log,
            sdk::find_sdk,
            android::list_devices,
            android::start_avd,
            gradle::build_project,
            gradle::run_project,
            gradle::package_project,
            gradle::clean_project,
            gradle::stop_gradle_daemons,
            chat::chat_check,
            chat::chat_send,
            chat::chat_stop,
            process::stop_task,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                let mut handles = app.state::<process::TaskState>().handles();
                handles.extend(app.state::<chat::ChatState>().handles());
                process::shutdown(&handles);
            }
        });
}
