//! Chats with a command-line agent, kept per project.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Model;
use super::images::PreparedImage;
use super::viewer::{Tab, remove_and_neighbour};
use crate::backend::chat::{self, ChatAccess, ChatEffort, ChatRunResult, ChatState};
use crate::backend::error::AppResult;
use crate::backend::process::{Stream, TaskEvent};
use crate::storage::JsonFile;
use crate::text::chat_protocol::{Item, ItemKind, Update, interpret, shorten};
use crate::text::markdown::{self, Block};
use crate::text::time::now_ms;

const NEW_CHAT_TITLE: &str = "Новый чат";
const MAX_TITLE_CHARS: usize = 60;
const MAX_STORED_CHATS: usize = 100;
const MAX_STORED_ITEMS: usize = 400;
const MAX_ATTACHMENTS: usize = 10;
/// How much of the program's error output is kept to explain a failure.
const MAX_ERROR_LINES: usize = 8;

#[derive(Clone, Serialize, Deserialize)]
pub struct ChatItem {
    pub id: u64,
    #[serde(flatten)]
    pub item: Item,
    #[serde(skip)]
    blocks: OnceCell<Vec<Block>>,
}

impl ChatItem {
    /// The text as Markdown, parsed once.
    pub fn blocks(&self) -> &[Block] {
        self.blocks.get_or_init(|| markdown::parse(&self.item.text))
    }
}

fn default_access() -> ChatAccess {
    ChatAccess::Auto
}

fn default_effort() -> ChatEffort {
    ChatEffort::Medium
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub title: String,
    /// Session reported by the program; passing it back continues the conversation.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default = "default_access")]
    pub access: ChatAccess,
    /// Id from the local model list; None means the program's default model.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_effort")]
    pub effort: ChatEffort,
    #[serde(default)]
    pub created_at: i64,
    /// Unix milliseconds.
    #[serde(default)]
    pub updated_at: i64,
    pub items: Vec<ChatItem>,
}

/// State that only exists while the program runs.
#[derive(Default)]
pub struct ChatRuntime {
    pub running: bool,
    pub stopping: bool,
    /// Text of the answer being received right now.
    pub streaming: String,
    /// Unsent message.
    pub draft: String,
    /// Pictures waiting to be sent with the next message.
    pub attachments: Vec<PreparedImage>,
    /// The program has reported the result of the current request.
    finished: bool,
    errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatModel {
    /// What is passed to the chat program.
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub hint: String,
}

pub struct Chats {
    /// Chats of every project opened in this session, by project path. A list stays here after
    /// switching away, so an answer that ends later still gets into its own project.
    by_project: HashMap<String, Vec<Chat>>,
    current: Option<String>,
    runtime: HashMap<String, ChatRuntime>,
    /// Chats shown as tabs, in tab order.
    pub open_ids: Vec<String>,
    next_item: u64,
    /// Projects whose stored chats have been read. Others must not be saved: it would erase them.
    loaded: HashSet<String>,
    loading: HashSet<String>,
    /// Name or path of the chat program (a local setting), and where it was found.
    pub command: String,
    pub command_path: Option<String>,
    pub command_error: Option<String>,
    pub checking: bool,
    /// Models to choose from, besides the default one.
    pub models: Vec<ChatModel>,
    pub(super) storage: JsonFile,
    pub(super) state: Arc<ChatState>,
}

impl Chats {
    pub(super) fn new(storage: JsonFile) -> Self {
        Self {
            by_project: HashMap::new(),
            current: None,
            runtime: HashMap::new(),
            open_ids: Vec::new(),
            next_item: 1,
            loaded: HashSet::new(),
            loading: HashSet::new(),
            command: String::new(),
            command_path: None,
            command_error: None,
            checking: false,
            models: Vec::new(),
            storage,
            state: Default::default(),
        }
    }

    pub fn list(&self) -> &[Chat] {
        self.current
            .as_ref()
            .and_then(|path| self.by_project.get(path))
            .map_or(&[], Vec::as_slice)
    }

    /// Most recent first.
    pub fn sorted(&self) -> Vec<&Chat> {
        let mut list: Vec<&Chat> = self.list().iter().collect();
        list.sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
        list
    }

    pub fn get(&self, id: &str) -> Option<&Chat> {
        self.list().iter().find(|chat| chat.id == id)
    }

    pub fn is_configured(&self) -> bool {
        self.command_path.is_some()
    }

    pub fn runtime(&self, id: &str) -> Option<&ChatRuntime> {
        self.runtime.get(id)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.runtime.get(id).is_some_and(|rt| rt.running)
    }

    pub fn any_running(&self) -> bool {
        self.runtime.values().any(|rt| rt.running)
    }

    pub fn runtime_mut(&mut self, id: &str) -> &mut ChatRuntime {
        self.runtime.entry(id.to_string()).or_default()
    }

    fn find_mut(&mut self, project: &str, id: &str) -> Option<&mut Chat> {
        self.by_project
            .get_mut(project)?
            .iter_mut()
            .find(|chat| chat.id == id)
    }

    fn add_item(&mut self, project: &str, id: &str, item: Item) {
        let item_id = self.next_item;
        if let Some(chat) = self.find_mut(project, id) {
            chat.items.push(ChatItem {
                id: item_id,
                item,
                blocks: OnceCell::new(),
            });
            chat.updated_at = now_ms();
            self.next_item += 1;
        }
    }

    fn save(&self, project: &str) {
        let Some(chats) = self
            .by_project
            .get(project)
            .filter(|_| self.loaded.contains(project))
        else {
            return;
        };
        // An untouched new chat is not worth keeping.
        let mut chats: Vec<&Chat> = chats.iter().filter(|chat| !chat.items.is_empty()).collect();
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.updated_at));
        chats.truncate(MAX_STORED_CHATS);
        let result = if chats.iter().any(|chat| chat.items.len() > MAX_STORED_ITEMS) {
            let mut chats: Vec<Chat> = chats.into_iter().cloned().collect();
            for chat in &mut chats {
                chat.items
                    .drain(..chat.items.len().saturating_sub(MAX_STORED_ITEMS));
            }
            self.storage.set(project, &chats)
        } else {
            self.storage.set(project, &chats)
        };
        if let Err(e) = result {
            eprintln!("chats: {e}");
        }
    }

    fn save_current(&self) {
        if let Some(project) = &self.current {
            self.save(project);
        }
    }

    /// Applies what the program printed about the current request.
    fn receive(&mut self, project: &str, id: &str, event: TaskEvent) {
        let TaskEvent::Lines { lines } = event else {
            return;
        };
        for line in lines {
            if !matches!(line.stream, Stream::Stdout) {
                let errors = &mut self.runtime_mut(id).errors;
                if !line.text.trim().is_empty() {
                    errors.push(line.text);
                    if errors.len() > MAX_ERROR_LINES {
                        errors.remove(0);
                    }
                }
                continue;
            }
            for update in interpret(&line.text) {
                match update {
                    // Saved at once: without it an interrupted conversation could not be
                    // continued.
                    Update::Session(session) => {
                        if let Some(chat) = self.find_mut(project, id)
                            && chat.session_id.as_ref() != Some(&session)
                        {
                            chat.session_id = Some(session);
                            self.save(project);
                        }
                    }
                    Update::StreamReset => self.runtime_mut(id).streaming.clear(),
                    Update::StreamDelta(text) => self.runtime_mut(id).streaming.push_str(&text),
                    Update::Item(item) => self.add_item(project, id, item),
                    Update::Done => self.runtime_mut(id).finished = true,
                }
            }
        }
    }

    fn finish(&mut self, project: &str, id: &str, result: &AppResult<ChatRunResult>) {
        let Some(rt) = self.runtime.get_mut(id) else {
            return; // the chat was removed
        };
        let streamed = std::mem::take(&mut rt.streaming);
        let errors = std::mem::take(&mut rt.errors).join("\n");
        let finished = rt.finished;
        (rt.running, rt.stopping) = (false, false);
        match result {
            Ok(result) if result.cancelled => {
                // Keep what had already been written when Stop was pressed.
                if !streamed.trim().is_empty() {
                    self.add_item(project, id, Item::new(ItemKind::Assistant, streamed));
                }
                self.add_item(project, id, Item::new(ItemKind::Info, "Ответ остановлен."));
            }
            Ok(_) if finished => {}
            Ok(result) => {
                let code = result.exit_code.map_or("?".into(), |code| code.to_string());
                let text = if errors.is_empty() {
                    format!("Программа чата завершилась с кодом {code} без ответа.")
                } else {
                    errors
                };
                self.add_item(project, id, Item::new(ItemKind::Error, text));
            }
            Err(e) => self.add_item(project, id, Item::new(ItemKind::Error, e.to_string())),
        }
        self.save(project);
    }
}

fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let part = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

impl Model {
    /// Why a message can't be sent, or None if it can.
    pub fn chat_blocked(&self) -> Option<&'static str> {
        if !self.project.trusted() {
            Some("Сначала подтвердите, что доверяете проекту")
        } else if !self.chats.is_configured() {
            Some("Сначала укажите программу чата в панели «Чаты»")
        } else {
            None
        }
    }

    // --- reading ------------------------------------------------------------------------------

    /// Shows the chats of the project that has just been opened.
    pub(super) fn load_chats(&mut self) {
        // Answers still arriving belong to the previous project; stop them.
        let running: Vec<String> = self
            .chats
            .list()
            .iter()
            .filter(|chat| self.chats.is_running(&chat.id))
            .map(|chat| chat.id.clone())
            .collect();
        for id in running {
            self.stop_chat(&id);
        }
        self.chats.open_ids.clear();
        self.chats.current = self.project.path().map(String::from);
        let Some(project) = self.chats.current.clone() else {
            return;
        };
        self.chats.by_project.entry(project.clone()).or_default();
        if self.chats.loaded.contains(&project) || !self.chats.loading.insert(project.clone()) {
            return;
        }
        let storage = self.chats.storage.clone();
        let key = project.clone();
        self.jobs.spawn_blocking(
            move || storage.get::<Vec<Chat>>(&key),
            move |model, result| match result {
                Ok(stored) => model.chats_loaded(project, stored.unwrap_or_default()),
                Err(e) => {
                    model.chats.loading.remove(&project);
                    model.toasts.error("Чаты", e);
                }
            },
        );
    }

    fn chats_loaded(&mut self, project: String, mut stored: Vec<Chat>) {
        let chats = &mut self.chats;
        chats.loading.remove(&project);
        let last = stored
            .iter()
            .flat_map(|chat| &chat.items)
            .map(|item| item.id)
            .max();
        // Chats started while the stored ones were being read.
        let mut started = chats.by_project.remove(&project).unwrap_or_default();
        for item in started.iter_mut().flat_map(|chat| &mut chat.items) {
            item.id += last.unwrap_or(0);
        }
        chats.next_item += last.unwrap_or(0);
        stored.append(&mut started);
        chats.by_project.insert(project.clone(), stored);
        chats.loaded.insert(project);
    }

    // --- chat program -------------------------------------------------------------------------

    pub(super) fn restore_chat_settings(&mut self) {
        self.chats.models = self.setting("chatModels").unwrap_or_default();
        if let Some(command) = self.setting::<String>("chatCommand") {
            self.set_chat_command(command, false);
        }
    }

    pub fn set_chat_command(&mut self, command: String, notify: bool) {
        let command = command.trim().to_string();
        self.save_setting("chatCommand", &command);
        self.chats.command = command.clone();
        self.chats.command_error = None;
        if command.is_empty() {
            self.chats.command_path = None;
            return;
        }
        self.chats.checking = true;
        self.jobs
            .spawn(chat::chat_check(command.clone()), move |model, result| {
                if model.chats.command != command {
                    return; // changed again meanwhile
                }
                model.chats.checking = false;
                match result {
                    Ok(path) => {
                        if notify {
                            model
                                .toasts
                                .success(format!("Программа чата найдена: {path}"));
                        }
                        model.chats.command_path = Some(path);
                    }
                    Err(e) => {
                        model.chats.command_path = None;
                        model.chats.command_error = Some(e.to_string());
                    }
                }
            });
    }

    pub fn set_chat_models(&mut self, models: Vec<ChatModel>) {
        self.save_setting("chatModels", &models);
        self.chats.models = models;
    }

    // --- tabs ---------------------------------------------------------------------------------

    pub fn open_chat(&mut self, id: &str) {
        if !self.chats.open_ids.iter().any(|open| open == id) {
            self.chats.open_ids.push(id.to_string());
        }
        self.viewer.active = Tab::Chat(id.to_string());
    }

    pub fn close_chat_tab(&mut self, id: &str) {
        let Some(index) = self.chats.open_ids.iter().position(|open| open == id) else {
            return;
        };
        let next = remove_and_neighbour(&mut self.chats.open_ids, index).cloned();
        if self.viewer.active == Tab::Chat(id.to_string()) {
            self.viewer.active = next.map_or(Tab::None, Tab::Chat);
        }
    }

    /// For the toolbar button: goes to an unused chat if there is one, otherwise starts a new one.
    pub fn new_chat(&mut self) {
        if !self.chats.is_configured() {
            let text = "Сначала укажите программу чата в панели «Чаты» (шестерёнка)";
            self.toasts.warning(text);
            return;
        }
        let unused = self.chats.list().iter().find(|chat| chat.items.is_empty());
        match unused.map(|chat| chat.id.clone()) {
            Some(id) => self.open_chat(&id),
            None => self.create_chat(),
        }
    }

    pub fn create_chat(&mut self) {
        // A new chat starts with the settings of the most recent one.
        let latest = self
            .chats
            .sorted()
            .first()
            .map(|chat| (chat.model.clone(), chat.effort));
        let (model, effort) = latest.unwrap_or((None, default_effort()));
        let now = now_ms();
        let chat = Chat {
            id: new_id(),
            title: NEW_CHAT_TITLE.into(),
            session_id: None,
            access: default_access(),
            model,
            effort,
            created_at: now,
            updated_at: now,
            items: Vec::new(),
        };
        let id = chat.id.clone();
        let current = self.chats.current.clone();
        if let Some(list) = current.and_then(|path| self.chats.by_project.get_mut(&path)) {
            list.push(chat);
            self.open_chat(&id);
        }
    }

    /// Removes the chat from StudioLite's list. The program keeps its own copy of the session.
    pub fn remove_chat(&mut self, id: &str) {
        self.stop_chat(id);
        self.close_chat_tab(id);
        let current = self.chats.current.clone();
        if let Some(list) = current.and_then(|path| self.chats.by_project.get_mut(&path)) {
            list.retain(|chat| chat.id != id);
        }
        self.chats.runtime.remove(id);
        self.chats.save_current();
    }

    pub fn update_chat(&mut self, id: &str, change: impl FnOnce(&mut Chat)) {
        if let Some(project) = self.chats.current.clone()
            && let Some(chat) = self.chats.find_mut(&project, id)
        {
            change(chat);
            self.chats.save(&project);
        }
    }

    // --- messages -----------------------------------------------------------------------------

    /// Prepares pictures in the background and attaches them to the chat's draft.
    pub fn attach_images(
        &mut self,
        id: &str,
        load: impl FnOnce() -> Vec<Result<PreparedImage, String>> + Send + 'static,
    ) {
        let id = id.to_string();
        self.jobs.spawn_blocking(load, move |model, images| {
            for image in images {
                let attachments = &mut model.chats.runtime_mut(&id).attachments;
                match image {
                    Err(e) => model.toasts.error("Изображение", e),
                    Ok(image) if attachments.len() < MAX_ATTACHMENTS => attachments.push(image),
                    Ok(_) => {
                        model.toasts.warning(format!(
                            "Не больше {MAX_ATTACHMENTS} изображений в одном сообщении"
                        ));
                        break;
                    }
                }
            }
        });
    }

    /// Whether the chat's draft can be sent.
    pub fn can_send(&self, id: &str) -> bool {
        self.chat_blocked().is_none()
            && self.chats.runtime(id).is_some_and(|rt| {
                !rt.running && !(rt.draft.trim().is_empty() && rt.attachments.is_empty())
            })
    }

    /// Sends the chat's draft.
    pub fn send_message(&mut self, id: &str) {
        let Some(project) = self.chats.current.clone().filter(|_| self.can_send(id)) else {
            return;
        };
        let rt = self.chats.runtime_mut(id);
        let prompt = std::mem::take(&mut rt.draft).trim().to_string();
        let attachments = std::mem::take(&mut rt.attachments);
        (rt.running, rt.stopping, rt.finished) = (true, false, false);
        rt.streaming.clear();
        rt.errors.clear();

        let mut item = Item::new(ItemKind::User, prompt.clone());
        // Only the small previews are kept in the history, not the full pictures.
        item.images = attachments
            .iter()
            .map(|image| image.preview.clone())
            .collect();
        let Some(chat) = self.chats.find_mut(&project, id) else {
            return;
        };
        if chat.items.is_empty() {
            let first_line = prompt.lines().next().unwrap_or("Изображение");
            chat.title = shorten(first_line, MAX_TITLE_CHARS);
        }
        let (session, access) = (chat.session_id.clone(), chat.access);
        let (model, effort) = (chat.model.clone(), chat.effort);
        self.chats.add_item(&project, id, item);
        self.chats.save(&project);

        let images = attachments.into_iter().map(|image| image.image).collect();
        let command = self.chats.command.clone();
        let state = self.chats.state.clone();
        let (event_project, event_chat) = (project.clone(), id.to_string());
        let events = self.jobs.channel(move |model: &mut Model, event| {
            model.chats.receive(&event_project, &event_chat, event);
        });
        let id = id.to_string();
        let (work_project, work_id) = (project.clone(), id.clone());
        let work = async move {
            chat::chat_send(
                work_project,
                work_id,
                command,
                prompt,
                Some(images),
                session,
                access,
                model,
                Some(effort),
                events,
                &state,
            )
            .await
        };
        self.jobs.spawn(work, move |model, result| {
            model.chats.finish(&project, &id, &result);
            if let Err(e) = result {
                model.toasts.error("Чат", e);
            }
            // The agent may have changed files in the project.
            if model.project.path() == Some(&project) {
                model.refresh_git_status();
                model.refresh_tree();
                model.reload_active_file();
            }
        });
    }

    pub fn stop_chat(&mut self, id: &str) {
        let running = self
            .chats
            .runtime
            .get_mut(id)
            .filter(|rt| rt.running && !rt.stopping);
        let Some(rt) = running else {
            return;
        };
        rt.stopping = true;
        let state = self.chats.state.clone();
        let chat = id.to_string();
        let work = async move { (chat::chat_stop(chat.clone(), &state).await, chat) };
        self.jobs.spawn(work, |model, (result, id)| {
            if let Err(e) = result {
                model.chats.runtime_mut(&id).stopping = false;
                model.toasts.error("Чат", e);
            }
        });
    }

    /// On exit there is no time to wait for the program, so what it has written so far is kept.
    pub(super) fn save_interrupted_answers(&mut self) {
        self.update();
        let running: Vec<(String, String)> = self
            .chats
            .by_project
            .iter()
            .flat_map(|(project, chats)| chats.iter().map(move |c| (project.clone(), c.id.clone())))
            .filter(|(_, id)| self.chats.is_running(id))
            .collect();
        for (project, id) in running {
            let result = ChatRunResult {
                exit_code: None,
                cancelled: true,
                duration_ms: 0,
            };
            self.chats.finish(&project, &id, &Ok(result));
        }
    }
}
