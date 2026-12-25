//! Chat with a command-line coding agent.
//!
//! Every open conversation has its own process, started inside the project folder and kept
//! running between messages. Both sides exchange one JSON object per line; what the lines mean
//! is known by `text::chat_protocol`. Which program to run is a local setting; without one the
//! usual places are searched for the default program.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::backend::error::{AppError, AppResult};
use crate::backend::events::Channel;
use crate::backend::fs::project_dir;
use crate::backend::process::{
    TaskEvent, TaskHandle, TaskOutput, command as new_command, run_streaming_with_input,
};
use crate::text::chat_tasks::{Answers, ChatUsage, Usage};

/// The program that is looked for when none is configured.
const DEFAULT_PROGRAM: &str = "claude";
/// Editors keep a copy of it with their extension.
const EDITOR_FOLDERS: [&str; 4] = [".vscode", ".vscode-insiders", ".cursor", ".windsurf"];
const EDITOR_EXTENSION: &str = "anthropic.claude-code-";

/// The conversations whose program is running.
#[derive(Default)]
pub struct ChatState {
    sessions: Mutex<Vec<Session>>,
}

struct Session {
    chat: String,
    handle: Arc<TaskHandle>,
    /// None once the program was told that nothing more will come.
    input: Option<UnboundedSender<Vec<u8>>>,
}

/// Removes the session from `ChatState` when its program ends, however it ends.
pub struct RunningChat {
    state: Arc<ChatState>,
    handle: Arc<TaskHandle>,
    input: Option<UnboundedReceiver<Vec<u8>>>,
}

impl ChatState {
    pub fn handles(&self) -> Vec<Arc<TaskHandle>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.iter().map(|s| s.handle.clone()).collect()
    }

    /// Registers a session for the chat. What is sent to it before the program is up waits.
    pub fn begin(self: &Arc<Self>, chat: &str) -> RunningChat {
        self.close(chat);
        let handle = Arc::new(TaskHandle::default());
        let (sender, input) = unbounded_channel();
        self.sessions.lock().unwrap().push(Session {
            chat: chat.to_string(),
            handle: handle.clone(),
            input: Some(sender),
        });
        RunningChat {
            state: self.clone(),
            handle,
            input: Some(input),
        }
    }

    /// Writes one line to the chat's program. Returns false if there is none.
    pub fn send(&self, chat: &str, line: &Value) -> bool {
        let mut bytes = line.to_string().into_bytes();
        bytes.push(b'\n');
        let sessions = self.sessions.lock().unwrap();
        let input = sessions
            .iter()
            .filter(|s| s.chat == chat)
            .find_map(|s| s.input.as_ref());
        input.is_some_and(|input| input.send(bytes).is_ok())
    }

    /// Tells the chat's program to finish. The handle is for stopping it if it does not.
    pub fn close(&self, chat: &str) -> Option<Arc<TaskHandle>> {
        let mut sessions = self.sessions.lock().unwrap();
        let open = |s: &&mut Session| s.chat == chat && s.input.is_some();
        let session = sessions.iter_mut().find(open)?;
        session.input = None;
        Some(session.handle.clone())
    }

    /// Stops the chat's program without waiting for it.
    pub fn cancel(&self, chat: &str) {
        for session in self.sessions.lock().unwrap().iter() {
            if session.chat == chat {
                session.handle.cancel();
            }
        }
    }
}

impl Drop for RunningChat {
    fn drop(&mut self) {
        let mut sessions = self.state.sessions.lock().unwrap();
        sessions.retain(|s| !Arc::ptr_eq(&s.handle, &self.handle));
    }
}

/// What the agent may do on its own.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatAccess {
    /// Read and search the project; edits and shell commands are refused.
    ReadOnly,
    /// Ask the user before every edit and command.
    Ask,
    /// Investigate and propose a plan without changing anything.
    Plan,
    /// Create and edit files in the project without asking.
    EditFiles,
    /// The CLI's own classifier decides which actions are safe to run.
    Auto,
}

impl ChatAccess {
    pub fn permission_mode(self) -> &'static str {
        match self {
            ChatAccess::ReadOnly | ChatAccess::Ask => "default",
            ChatAccess::Plan => "plan",
            ChatAccess::EditFiles => "acceptEdits",
            ChatAccess::Auto => "auto",
        }
    }

    /// The access that a mode reported by the program stands for.
    pub fn from_mode(mode: &str) -> Option<Self> {
        match mode {
            "default" | "manual" => Some(ChatAccess::Ask),
            "plan" => Some(ChatAccess::Plan),
            "acceptEdits" => Some(ChatAccess::EditFiles),
            "auto" => Some(ChatAccess::Auto),
            _ => None,
        }
    }

    /// The mode alone is no guarantee: the project's or the user's settings may allow tools
    /// in advance. A denied tool stays denied whatever they say.
    fn denied_tools(self) -> Option<&'static str> {
        match self {
            ChatAccess::ReadOnly => Some("Bash,PowerShell,Edit,Write,NotebookEdit"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatEffort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ChatEffort {
    pub fn as_arg(self) -> &'static str {
        match self {
            ChatEffort::Low => "low",
            ChatEffort::Medium => "medium",
            ChatEffort::High => "high",
            ChatEffort::Xhigh => "xhigh",
            ChatEffort::Max => "max",
        }
    }
}

/// Model names come from local settings and go on the command line.
fn is_valid_model(model: &str) -> bool {
    (1..=100).contains(&model.len())
        && !model.starts_with('-')
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:[]".contains(c))
}

/// A picture attached to a message, already base64-encoded by the interface.
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ChatImage {
    pub media_type: String,
    pub data: String,
}

const MAX_IMAGES: usize = 10;
/// Base64 length; about 7.5 MB of image data.
const MAX_IMAGE_BASE64_LEN: usize = 10 * 1024 * 1024;
const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

fn validate_images(images: &[ChatImage]) -> AppResult<()> {
    if images.len() > MAX_IMAGES {
        return Err(AppError::InvalidArgument(trf!(
            "не больше {MAX_IMAGES} изображений в одном сообщении",
            "no more than {MAX_IMAGES} images in one message"
        )));
    }
    for image in images {
        if !IMAGE_TYPES.contains(&image.media_type.as_str()) {
            return Err(AppError::InvalidArgument(trf!(
                "формат изображения «{}» не поддерживается",
                "the image format “{}” is not supported",
                image.media_type
            )));
        }
        let is_base64 = image
            .data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        if image.data.is_empty() || !is_base64 {
            return Err(AppError::InvalidArgument(
                tr!("повреждённое изображение", "damaged image").into(),
            ));
        }
        if image.data.len() > MAX_IMAGE_BASE64_LEN {
            return Err(AppError::InvalidArgument(
                tr!("изображение слишком большое", "the image is too large").into(),
            ));
        }
    }
    Ok(())
}

/// One user message for the program: text plus image blocks.
pub fn user_message(prompt: &str, images: &[ChatImage]) -> AppResult<Value> {
    validate_images(images)?;
    let mut content = Vec::new();
    if !prompt.trim().is_empty() {
        content.push(serde_json::json!({ "type": "text", "text": prompt }));
    }
    for image in images {
        content.push(serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": image.media_type, "data": image.data },
        }));
    }
    if content.is_empty() {
        return Err(AppError::InvalidArgument(
            tr!("пустое сообщение", "empty message").into(),
        ));
    }
    Ok(serde_json::json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    }))
}

/// How the program ended.
#[derive(Debug)]
pub struct ChatEnd {
    pub exit_code: Option<i32>,
    pub cancelled: bool,
}

fn executable_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            name.to_string(),
        ]
    } else {
        vec![name.to_string()]
    }
}

/// Folders inside `dir`, the most recently changed first.
fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            (
                entry.metadata().and_then(|m| m.modified()).ok(),
                entry.path(),
            )
        })
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, path)| path).collect()
}

/// The copy of the default program that came with an editor's extension.
fn bundled_with_editor(home: &Path) -> Option<PathBuf> {
    let extensions = EDITOR_FOLDERS
        .iter()
        .flat_map(|editor| subfolders(&home.join(editor).join("extensions")));
    extensions
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with(EDITOR_EXTENSION)
        })
        .map(|path| {
            let name = format!("{DEFAULT_PROGRAM}{}", std::env::consts::EXE_SUFFIX);
            path.join("resources").join("native-binary").join(name)
        })
        .find(|path| path.is_file())
}

/// Folders where user-installed command-line tools usually live. A desktop app started
/// from the Dock or Explorer does not get the shell's PATH, so these are searched too.
fn extra_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join("bin"));
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join(".volta").join("bin"));
        dirs.push(home.join(".claude").join("local"));
        // One folder per installed version of Node.js, the newest first.
        let versions = subfolders(&home.join(".nvm").join("versions").join("node"));
        dirs.extend(versions.into_iter().map(|version| version.join("bin")));
        if cfg!(windows) {
            dirs.push(home.join("AppData").join("Roaming").join("npm"));
        }
    }
    if !cfg!(windows) {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for dir in extra_bin_dirs() {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Resolves the configured program: either an absolute path to a file or a bare
/// executable name. Anything else (arguments, shell syntax, relative paths) is rejected.
fn resolve_cli(configured: &str) -> AppResult<PathBuf> {
    let configured = configured.trim();
    let not_found = || AppError::ChatCliNotFound(configured.to_string());
    if configured.is_empty() {
        return Err(not_found());
    }
    let as_path = Path::new(configured);
    if as_path.is_absolute() {
        return if as_path.is_file() {
            Ok(as_path.to_path_buf())
        } else {
            Err(not_found())
        };
    }
    let bare_name = configured
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && !configured.starts_with('-');
    if !bare_name {
        return Err(AppError::InvalidArgument(trf!(
            "«{configured}»: нужно имя программы или полный путь к ней, без аргументов",
            "“{configured}”: a program name or its full path is needed, without arguments"
        )));
    }
    search_dirs()
        .into_iter()
        .flat_map(|dir| {
            executable_names(configured)
                .into_iter()
                .map(move |name| dir.join(name))
        })
        .find(|candidate| candidate.is_file())
        .ok_or_else(not_found)
}

/// Session ids are UUIDs; this keeps anything else off the command line.
fn is_valid_session_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The configured program, or the default one wherever it is installed.
fn find_program(configured: &str) -> AppResult<PathBuf> {
    if !configured.trim().is_empty() {
        return resolve_cli(configured);
    }
    resolve_cli(DEFAULT_PROGRAM).or_else(|e| {
        let home = std::env::home_dir();
        home.and_then(|home| bundled_with_editor(&home)).ok_or(e)
    })
}

/// Where the program keeps its records, with a folder for each project.
fn records() -> Option<PathBuf> {
    let own = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty());
    let config = own.map(PathBuf::from);
    let config = config.or_else(|| Some(std::env::home_dir()?.join(".claude")))?;
    Some(config.join("projects"))
}

/// What an agent has used so far, by the record of it. None if there is none.
pub fn agent_usage(session: &str, agent: &str) -> Option<Usage> {
    usage_in(&records()?, session, agent)
}

fn usage_in(records: &Path, session: &str, agent: &str) -> Option<Usage> {
    let plain = agent
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain || agent.is_empty() || !is_valid_session_id(session) {
        return None;
    }
    let file = Path::new(session)
        .join("subagents")
        .join(format!("agent-{agent}.jsonl"));
    let projects = std::fs::read_dir(records).ok()?.flatten();
    let path = projects
        .map(|project| project.path().join(&file))
        .find(|path| path.is_file())?;
    // It may be written right now, in the middle of a letter.
    let record = std::fs::read(path).ok()?;
    Usage::sum(&String::from_utf8_lossy(&record))
}

/// What a chat has used in all its conversations, with its agents. None if there is no record.
pub fn chat_usage(sessions: &[String]) -> Option<ChatUsage> {
    chat_usage_in(&records()?, sessions)
}

fn chat_usage_in(records: &Path, sessions: &[String]) -> Option<ChatUsage> {
    let projects = std::fs::read_dir(records).ok()?.flatten();
    let projects: Vec<PathBuf> = projects.map(|project| project.path()).collect();
    let mut answers = Answers::default();
    let read = |answers: &mut Answers, path: &Path| {
        let record = std::fs::read(path).ok()?;
        answers.read(&String::from_utf8_lossy(&record));
        Some(())
    };
    let mut found = false;
    let mut folders = Vec::new();
    for session in sessions.iter().filter(|id| is_valid_session_id(id)) {
        for project in &projects {
            found |= read(&mut answers, &project.join(format!("{session}.jsonl"))).is_some();
            folders.push(project.join(session).join("subagents"));
        }
    }
    let own = answers.sum().total();
    // Some agents have folders of their own.
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            // Links are not followed: they could lead round in circles.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                read(&mut answers, &path);
            }
        }
    }
    let all = answers.sum();
    found.then(|| ChatUsage {
        all,
        agents: all.total().saturating_sub(own),
    })
}

/// Checks that the program can be found and returns its full path.
pub fn chat_check(command: &str) -> AppResult<String> {
    Ok(find_program(command)?.to_string_lossy().into_owned())
}

pub struct ChatOptions {
    pub project: String,
    /// Empty for the default program.
    pub command: String,
    /// The conversation to continue.
    pub session_id: Option<String>,
    pub access: ChatAccess,
    pub model: Option<String>,
    pub effort: ChatEffort,
}

/// Runs the chat's program until it ends, forwarding what it prints.
pub async fn chat_run(
    options: ChatOptions,
    mut chat: RunningChat,
    on_event: Channel<TaskEvent>,
) -> AppResult<ChatEnd> {
    let project = project_dir(&options.project)?;
    let program = find_program(&options.command)?;

    let mut cmd = new_command(&program);
    cmd.current_dir(&project).args([
        "--print",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-mode",
        options.access.permission_mode(),
        // Questions about permissions come as lines and are answered with lines.
        "--permission-prompt-tool",
        "stdio",
        "--effort",
        options.effort.as_arg(),
    ]);
    if let Some(denied) = options.access.denied_tools() {
        cmd.args(["--disallowedTools", denied]);
    }
    let model = options.model.as_deref().map(str::trim);
    if let Some(model) = model.filter(|model| !model.is_empty()) {
        if !is_valid_model(model) {
            return Err(AppError::InvalidArgument(trf!(
                "модель «{model}»",
                "model “{model}”"
            )));
        }
        cmd.args(["--model", model]);
    }
    if let Some(session) = options.session_id.as_deref().filter(|s| !s.is_empty()) {
        if !is_valid_session_id(session) {
            return Err(AppError::InvalidArgument(trf!(
                "сессия «{session}»",
                "session “{session}”"
            )));
        }
        cmd.args(["--resume", session]);
    }
    // The agent runs git, node and friends itself and needs the same PATH we searched.
    if let Ok(path) = std::env::join_paths(search_dirs()) {
        cmd.env("PATH", path);
    }

    let (out, forwarder) = TaskOutput::start(on_event);
    let input = chat.input.take();
    let name = program.to_string_lossy();
    let result = run_streaming_with_input(cmd, &name, &chat.handle, &out, input).await;
    drop(out);
    let _ = forwarder.await;
    match result {
        Ok(status) => Ok(ChatEnd {
            exit_code: status.code(),
            cancelled: false,
        }),
        Err(AppError::Cancelled) => Ok(ChatEnd {
            exit_code: None,
            cancelled: true,
        }),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_record_of_an_agent() {
        let dir = std::env::temp_dir().join(format!("studiolite-usage-{}", std::process::id()));
        let session = "bbfff874-17ac-4a73-89a9-50cf76f43d4c";
        let folder = dir.join("-home-shop").join(session).join("subagents");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(dir.join("-home-other")).unwrap();
        let line = r#"{"message":{"id":"m","usage":{"input_tokens":3,"output_tokens":4}}}"#;
        std::fs::write(folder.join("agent-a1.jsonl"), line).unwrap();
        assert_eq!(usage_in(&dir, session, "a1").unwrap().total(), 7);
        for (session, agent) in [(session, "a2"), (session, "../a1"), ("../..", "a1")] {
            assert_eq!(usage_in(&dir, session, agent), None);
        }

        // The whole chat: two conversations, the agent and one in a folder of its own.
        let other = "db897ca0-bc28-4c28-8538-5bc7aad34eb8";
        let project = dir.join("-home-shop");
        let answer = |id: &str| line.replace("\"m\"", &format!("\"{id}\""));
        let twice = [answer("1"), answer("1"), answer("2")].join("\n");
        std::fs::write(project.join(format!("{session}.jsonl")), twice).unwrap();
        std::fs::write(project.join(format!("{other}.jsonl")), answer("3")).unwrap();
        std::fs::create_dir_all(folder.join("more")).unwrap();
        std::fs::write(folder.join("more/agent-b.jsonl"), answer("4")).unwrap();
        let usage = chat_usage_in(&dir, &[session.into(), other.into()]).unwrap();
        assert_eq!((usage.all.total(), usage.agents), (35, 14));
        let unknown = "00000000-17ac-4a73-89a9-50cf76f43d4c";
        assert_eq!(chat_usage_in(&dir, &[unknown.into(), "../..".into()]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_commands_with_arguments_or_shell_syntax() {
        for bad in ["tool --flag", "a;b", "$(x)", "../tool", "-rf", "a|b"] {
            assert!(
                matches!(resolve_cli(bad), Err(AppError::InvalidArgument(_))),
                "{bad} must be rejected"
            );
        }
        assert!(matches!(
            resolve_cli("  "),
            Err(AppError::ChatCliNotFound(_))
        ));
        assert!(matches!(
            resolve_cli("no-such-program-studiolite"),
            Err(AppError::ChatCliNotFound(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn finds_a_bare_name_on_path_and_accepts_an_absolute_path() {
        let found = resolve_cli("sh").unwrap();
        assert!(found.is_absolute() && found.is_file());
        assert_eq!(resolve_cli(&found.to_string_lossy()).unwrap(), found);
        assert!(matches!(
            resolve_cli("/definitely/not/here"),
            Err(AppError::ChatCliNotFound(_))
        ));
    }

    /// The prompt must reach the program through stdin, and its output must come back as lines.
    #[cfg(unix)]
    #[tokio::test]
    async fn prompt_is_piped_to_stdin_and_output_streamed_back() {
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = events.clone();
        let channel = Channel::new(move |event: TaskEvent| {
            let json = serde_json::to_string(&event).unwrap();
            sink.lock().unwrap().push(json);
        });
        let (out, forwarder) = TaskOutput::start(channel);
        let handle = TaskHandle::default();
        let (sender, input) = unbounded_channel();
        sender.send(b"--not-a-flag\n".to_vec()).unwrap();
        sender.send(b"{\"type\":\"result\"}\n".to_vec()).unwrap();
        drop(sender);
        let cat = new_command("cat");
        let status = run_streaming_with_input(cat, "cat", &handle, &out, Some(input))
            .await
            .unwrap();
        drop(out);
        forwarder.await.unwrap();

        assert!(status.success());
        let log = events.lock().unwrap().join("\n");
        assert!(log.contains("--not-a-flag"), "{log}");
        assert!(log.contains(r#"{\"type\":\"result\"}"#), "{log}");
    }

    #[test]
    fn builds_a_message_with_text_and_images() {
        let images = vec![ChatImage {
            media_type: "image/png".into(),
            data: "aGVsbG8=".into(),
        }];
        let json = user_message("что тут?", &images).unwrap();
        assert_eq!(json["type"], "user");
        let content = json["message"]["content"].as_array().unwrap();
        assert_eq!(content[0]["text"], "что тут?");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "aGVsbG8=");

        // An image alone is a valid message: no empty text block is added.
        let only_image = user_message("  ", &images).unwrap();
        assert_eq!(
            only_image["message"]["content"].as_array().unwrap().len(),
            1
        );
        assert!(user_message("  ", &[]).is_err());
    }

    #[test]
    fn rejects_bad_images() {
        let image = |media_type: &str, data: &str| ChatImage {
            media_type: media_type.into(),
            data: data.into(),
        };
        assert!(validate_images(&[image("image/png", "aGVsbG8=")]).is_ok());
        assert!(validate_images(&[image("image/svg+xml", "aGVsbG8=")]).is_err());
        assert!(validate_images(&[image("image/png", "not base64!")]).is_err());
        assert!(validate_images(&[image("image/png", "")]).is_err());
        let many: Vec<ChatImage> = (0..11).map(|_| image("image/png", "aGVsbG8=")).collect();
        assert!(validate_images(&many).is_err());
    }

    #[test]
    fn validates_model_names() {
        assert!(is_valid_model("some-model-5-5"));
        assert!(is_valid_model("vendor.model-v2:0[1m]"));
        assert!(!is_valid_model("--dangerously-skip-permissions"));
        assert!(!is_valid_model("a b"));
        assert!(!is_valid_model(""));
    }

    #[test]
    fn validates_session_ids() {
        assert!(is_valid_session_id("e985accf-53a1-4cdd-b510-2790be8872d6"));
        assert!(!is_valid_session_id("--dangerously"));
        assert!(!is_valid_session_id("abc"));
        assert!(!is_valid_session_id("e985accf 53a1"));
    }

    #[test]
    fn a_chat_talks_to_its_latest_program() {
        let state = Arc::new(ChatState::default());
        let line = serde_json::json!({ "a": 1 });
        assert!(!state.send("a", &line));
        let mut first = state.begin("a");
        assert!(state.send("a", &line) && !state.send("b", &line));
        let received = first.input.as_mut().unwrap().try_recv().unwrap();
        assert_eq!(received, b"{\"a\":1}\n");

        let second = state.begin("a");
        // The first one ends later and must not take the second one with it.
        assert_eq!(state.handles().len(), 2);
        drop(first);
        assert!(state.send("a", &line));
        assert!(state.close("a").is_some() && state.close("a").is_none());
        assert!(!state.send("a", &line));
        drop(second);
        assert!(state.handles().is_empty());
    }

    #[test]
    fn finds_the_program_of_an_editor_extension() {
        let home = std::env::temp_dir().join(format!("studiolite-editor-{}", std::process::id()));
        assert_eq!(bundled_with_editor(&home), None);
        let extension = format!(".cursor/extensions/{EDITOR_EXTENSION}2.0.1/resources");
        let folder = home.join(extension).join("native-binary");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(bundled_with_editor(&home), None);
        let program = folder.join(format!("{DEFAULT_PROGRAM}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&program, "").unwrap();
        assert_eq!(bundled_with_editor(&home), Some(program));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
