//! Chats with a command-line agent, kept per project.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::Model;
use super::images::PreparedImage;
use super::viewer::Tab;
use crate::backend::chat::{self, ChatAccess, ChatEffort, ChatEnd, ChatOptions, ChatState};
use crate::backend::error::AppResult;
use crate::backend::fs;
use crate::backend::process::{Stream, TaskEvent};
use crate::storage::JsonFile;
pub use crate::text::chat_protocol::ChatModel;
use crate::text::chat_protocol::{
    self as protocol, Command, Decision, Item, ItemKind, Request, Update, interpret, shorten,
};
use crate::text::chat_tasks::{self, ChatUsage, Kind, Outcome, TaskUpdate};
use crate::text::diff::Diff;
use crate::text::limits::{Limits, Memory};
use crate::text::markdown::{self, Block};
use crate::text::time::now_ms;

const MAX_TITLE_CHARS: usize = 60;
const MAX_STORED_CHATS: usize = 100;
const MAX_STORED_ITEMS: usize = 400;
const MAX_ATTACHMENTS: usize = 10;
/// How much of the program's error output is kept to explain a failure.
const MAX_ERROR_LINES: usize = 8;
/// How long the program has to react to Stop before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// The answer about the limits is not waited for longer.
const LIMITS_WAIT: Duration = Duration::from_secs(15);
/// A conversation nobody continues does not keep its program running.
const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// The list of files to mention is read again after this time.
const FILES_AGE: Duration = Duration::from_secs(10);
/// The tokens of an agent at work are counted again after this time.
const COUNT_AGE: Duration = Duration::from_secs(2);
/// The same for a whole chat, whose record may be long.
const CHAT_COUNT_AGE: Duration = Duration::from_secs(5);
const COUNT_WAIT: Duration = Duration::from_millis(500);
/// So much of what a step of an agent has answered is kept.
const MAX_STEP_CHARS: usize = 600;
/// So much of the output of a background command is shown, in bytes.
const MAX_OUTPUT: u64 = 4000;
const LOST_SESSION: &str = "No conversation found";

fn stopped() -> &'static str {
    tr!("Ответ остановлен.", "The response was stopped.")
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ChatItem {
    pub id: u64,
    #[serde(flatten)]
    pub item: Item,
    #[serde(skip)]
    blocks: OnceCell<Vec<Block>>,
    /// Grows when the item changes, so that what was measured can be measured again.
    #[serde(skip)]
    pub version: u32,
}

impl ChatItem {
    /// The text as Markdown, parsed once.
    pub fn blocks(&self) -> &[Block] {
        self.blocks.get_or_init(|| markdown::parse(&self.item.text))
    }
}

fn default_access() -> ChatAccess {
    ChatAccess::Ask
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
    /// Sessions the chat had before this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past_sessions: Vec<String>,
    /// Tokens of all its requests. Kept, since the program deletes old records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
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

impl Chat {
    fn change_session(&mut self, session: Option<String>) {
        let past = std::mem::replace(&mut self.session_id, session);
        if let Some(past) = past.filter(|past| !self.past_sessions.contains(past)) {
            self.past_sessions.push(past);
        }
    }
}

/// The program is waiting for the user to decide something.
pub struct Pending {
    pub request: Request,
    /// What the edit would change.
    pub diff: Option<Diff>,
    /// For questions: the chosen options and the user's own answer to each of them.
    pub answers: Vec<Answer>,
    /// What the user adds when declining.
    pub comment: String,
}

#[derive(Default, Clone)]
pub struct Answer {
    pub chosen: Vec<usize>,
    pub own: String,
}

pub struct Question<'a> {
    pub text: &'a str,
    pub header: &'a str,
    pub several: bool,
    /// Names and explanations.
    pub options: Vec<(&'a str, &'a str)>,
}

impl Pending {
    pub fn questions(&self) -> Vec<Question<'_>> {
        fn text<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
            value[key].as_str().unwrap_or("")
        }
        fn question(value: &serde_json::Value) -> Question<'_> {
            let options = value["options"].as_array().into_iter().flatten();
            Question {
                text: text(value, "question"),
                header: text(value, "header"),
                several: value["multiSelect"] == true,
                options: options
                    .map(|option| (text(option, "label"), text(option, "description")))
                    .collect(),
            }
        }
        let questions = self.request.input["questions"].as_array();
        questions.into_iter().flatten().map(question).collect()
    }

    /// The answers in the form the program expects, or None while some are missing.
    pub fn decision(&self) -> Option<Decision> {
        let mut answers = Vec::new();
        for (question, answer) in self.questions().iter().zip(&self.answers) {
            let options = question.options.iter().enumerate();
            let mut parts: Vec<&str> = options
                .filter(|(i, _)| answer.chosen.contains(i))
                .map(|(_, option)| option.0)
                .collect();
            let own = answer.own.trim();
            if !own.is_empty() {
                parts.push(own);
            }
            if parts.is_empty() {
                return None;
            }
            answers.push((question.text.to_string(), parts.join(", ")));
        }
        Some(Decision::Answers(answers))
    }
}

/// An agent or a command the program has started and that is still at work.
pub struct Task {
    pub id: String,
    /// The call it comes from.
    pub call: String,
    pub kind: Kind,
    pub title: String,
    pub background: bool,
    pub started: Instant,
    /// What it does now.
    pub doing: String,
    pub stopping: bool,
    /// When its tokens were last counted.
    counted: Option<Instant>,
}

impl Task {
    /// A command the answer waits for is just a step of it.
    pub fn is_aside(&self) -> bool {
        self.background || self.kind == Kind::Agent
    }
}

/// A message on its way to the program.
pub struct Outgoing {
    pub text: String,
    pub attachments: Vec<PreparedImage>,
}

/// State that only exists while the program runs.
#[derive(Default)]
pub struct ChatRuntime {
    pub running: bool,
    pub stopping: bool,
    /// When the answer began.
    pub started: Option<Instant>,
    /// Text of the answer being received right now.
    pub streaming: String,
    /// What the program thinks before it answers.
    pub thinking: String,
    /// Tool calls that have not answered yet.
    pub active_tools: HashSet<String>,
    /// Agents and commands at work, also after the answer.
    pub tasks: Vec<Task>,
    /// Decisions the program is waiting for, the oldest first.
    pub requests: VecDeque<Pending>,
    /// Messages written during an answer, sent after it.
    pub queue: VecDeque<Outgoing>,
    /// Unsent message.
    pub draft: String,
    /// Pictures waiting to be sent with the next message.
    pub attachments: Vec<PreparedImage>,
    /// Number of the running program; what an older one still says is ignored.
    process: Option<u64>,
    /// Access the program was started with.
    started_as: Option<ChatAccess>,
    /// How much of the conversation still fits.
    pub memory: Option<Memory>,
    /// When the tokens of the chat were last counted. None: they have to be counted.
    counted: Option<Instant>,
    counting: bool,
    /// Counts answers, to tell whether a timer is still about the same one.
    turn: u64,
    /// The program has already been started for this draft.
    prepared: bool,
    /// The message being answered, in case it has to be sent again.
    unanswered: Option<serde_json::Value>,
    lost_session: bool,
    errors: Vec<String>,
}

pub struct Chats {
    /// Chats of every project opened in this session, by project path. A list stays here after
    /// switching away, so an answer that ends later still gets into its own project.
    by_project: HashMap<String, Vec<Chat>>,
    current: Option<String>,
    runtime: HashMap<String, ChatRuntime>,
    /// Chats shown as tabs.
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
    /// Models added by the user, and those the program told about.
    pub models: Vec<ChatModel>,
    known_models: Vec<ChatModel>,
    /// What can follow `/` in a message.
    pub commands: Vec<Command>,
    /// What is left of the plan and when it was learnt, in unix seconds.
    pub limits: Option<(Limits, i64)>,
    /// When it was last asked for, and whether the answer is still to come.
    limits_asked: Option<Instant>,
    limits_wanted: bool,
    /// The project's files, for mentioning them, and when the list was last asked for.
    pub files: Arc<Vec<String>>,
    files_read: Option<Instant>,
    next_process: u64,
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
            known_models: Vec::new(),
            commands: Vec::new(),
            limits: None,
            limits_asked: None,
            limits_wanted: false,
            files: Default::default(),
            files_read: None,
            next_process: 1,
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

    /// Models to choose from, besides the default one.
    pub fn model_options(&self) -> impl Iterator<Item = &ChatModel> {
        let added = self.models.iter();
        let added = added.filter(|m| !self.known_models.iter().any(|known| known.id == m.id));
        self.known_models.iter().chain(added)
    }

    /// Whether the program is waiting for the user's decision.
    pub fn is_waiting(&self, id: &str) -> bool {
        self.runtime(id).is_some_and(|rt| !rt.requests.is_empty())
    }

    pub fn limits_loading(&self) -> bool {
        // An older program does not answer.
        let recent = self
            .limits_asked
            .is_some_and(|at| at.elapsed() < LIMITS_WAIT);
        self.limits_wanted && recent
    }

    /// Whether the stored chats of the project are still being read.
    pub(super) fn is_loading(&self) -> bool {
        let current = self.current.as_ref();
        current.is_some_and(|project| self.loading.contains(project))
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

    pub fn any_waiting(&self) -> bool {
        self.runtime.values().any(|rt| !rt.requests.is_empty())
    }

    /// The call of a tool, also of one within an agent.
    pub fn call(&self, id: &str, call: &str) -> Option<&Item> {
        let mut items = self.get(id)?.items.iter().rev();
        items.find_map(|item| chat_tasks::look(&item.item, call))
    }

    /// Whether the program is at work, be it on an answer or aside.
    pub fn is_busy(&self, id: &str) -> bool {
        self.is_running(id) || self.has_background_tasks(id)
    }

    pub fn any_busy(&self) -> bool {
        self.runtime.keys().any(|id| self.is_busy(id))
    }

    fn has_background_tasks(&self, id: &str) -> bool {
        let tasks = self.runtime.get(id).map(|rt| &rt.tasks);
        tasks.is_some_and(|tasks| tasks.iter().any(|task| task.background))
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
                version: 0,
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

    /// The chat's state, if this is the program that is running for it now.
    fn current_runtime(&mut self, id: &str, process: u64) -> Option<&mut ChatRuntime> {
        let rt = self.runtime.get_mut(id);
        rt.filter(|rt| rt.process == Some(process))
    }

    fn tool_result(&mut self, project: &str, id: &str, tool: &str, change: impl FnOnce(&mut Item)) {
        let Some(chat) = self.find_mut(project, id) else {
            return;
        };
        for item in chat.items.iter_mut().rev() {
            if let Some(call) = chat_tasks::find(&mut item.item, tool) {
                change(call);
                item.version += 1;
                return;
            }
        }
    }

    /// The program is gone, and with it all it has started. Returns how many there were.
    fn drop_tasks(&mut self, id: &str) -> usize {
        let Some(rt) = self.runtime.get_mut(id) else {
            return 0;
        };
        let tasks = std::mem::take(&mut rt.tasks);
        let holds = |chats: &[Chat]| chats.iter().any(|chat| chat.id == id);
        let project = self.by_project.iter().find(|(_, chats)| holds(chats));
        let Some(project) = project.map(|(project, _)| project.clone()) else {
            return tasks.len();
        };
        for task in &tasks {
            self.task_ended(&project, id, task, Outcome::Stopped, "", None);
        }
        if !tasks.is_empty() {
            self.save(&project);
        }
        tasks.len()
    }

    fn task_ended(
        &mut self,
        project: &str,
        id: &str,
        task: &Task,
        outcome: Outcome,
        summary: &str,
        duration_ms: Option<u64>,
    ) {
        // A command that was waited for has answered with its output.
        if task.is_aside() {
            self.tool_result(project, id, &task.call, |call| {
                chat_tasks::finish(call, task.kind, outcome, summary, duration_ms);
            });
        }
    }

    /// The answer is over: keeps what had been written and clears what belonged to it.
    fn end_answer(&mut self, project: &str, id: &str) {
        let Some(rt) = self.runtime.get_mut(id) else {
            return;
        };
        let streamed = std::mem::take(&mut rt.streaming);
        (rt.running, rt.stopping, rt.started) = (false, false, None);
        rt.turn += 1;
        rt.counted = None;
        rt.thinking.clear();
        rt.active_tools.clear();
        rt.requests.clear();
        // Those the answer has waited for are over with it.
        let waited: Vec<Task> = rt.tasks.extract_if(.., |task| !task.background).collect();
        rt.unanswered = None;
        for task in waited {
            self.task_ended(project, id, &task, Outcome::Stopped, "", None);
        }
        if !streamed.trim().is_empty() {
            self.add_item(project, id, Item::new(ItemKind::Assistant, streamed));
        }
    }

    /// Shows an error, unless the program has just said the same as its answer.
    fn add_error(&mut self, project: &str, id: &str, text: String) {
        if let Some(chat) = self.find_mut(project, id)
            && let Some(last) = chat.items.last_mut()
            && last.item.kind == ItemKind::Assistant
            && last.item.text.trim() == text.trim()
        {
            last.item.kind = ItemKind::Error;
            last.version += 1;
        } else {
            self.add_item(project, id, Item::new(ItemKind::Error, text));
        }
        if self.find_mut(project, id).is_some_and(|chat| {
            let last = chat.items.last();
            last.is_some_and(|last| last.item.text.contains("/login"))
        }) {
            let hint = tr!(
                "Откройте терминал, запустите в нём программу чата и войдите в аккаунт. \
                        После этого отправьте сообщение ещё раз.",
                "Open a terminal, start the chat program in it and sign in to your account. \
                 Then send the message again."
            );
            self.add_item(project, id, Item::new(ItemKind::Info, hint));
        }
    }

    /// Messages that will not be sent now go back to the text box.
    fn return_queue(&mut self, id: &str) {
        let Some(rt) = self.runtime.get_mut(id) else {
            return;
        };
        let mut texts = Vec::new();
        let mut attachments = Vec::new();
        for message in rt.queue.drain(..) {
            texts.push(message.text);
            attachments.extend(message.attachments);
        }
        texts.push(std::mem::take(&mut rt.draft));
        texts.retain(|text| !text.is_empty());
        rt.draft = texts.join("\n\n");
        attachments.append(&mut rt.attachments);
        rt.attachments = attachments;
    }
}

/// What an edit that is waiting for permission would change.
fn preview(project: &str, tool: &str, input: &serde_json::Value) -> Option<Diff> {
    let path = Path::new(project).join(input["file_path"].as_str()?);
    let small = !std::fs::metadata(&path).is_ok_and(|m| m.len() > 2 * 1024 * 1024);
    let old = std::fs::read(&path).ok().filter(|_| small);
    let old = old.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    if tool == "Write" {
        let new = input["content"].as_str()?;
        return Some(Diff::between(old.as_deref().unwrap_or(""), new));
    }
    let from = input["old_string"].as_str()?;
    let to = input["new_string"].as_str()?;
    let old = old.filter(|old| !from.is_empty() && old.contains(from));
    Some(match old {
        None => Diff::between(from, to),
        Some(old) if input["replace_all"] == true => Diff::between(&old, &old.replace(from, to)),
        Some(old) => Diff::between(&old, &old.replacen(from, to, 1)),
    })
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
            Some(tr!(
                "Сначала подтвердите, что доверяете проекту",
                "First confirm that you trust the project"
            ))
        } else if !self.chats.is_configured() {
            Some(tr!(
                "Программа чата не найдена, см. «Чат» → «История чатов»",
                "The chat program was not found, see “Chat” → “Chat history”"
            ))
        } else {
            None
        }
    }

    // --- reading ------------------------------------------------------------------------------

    /// Shows the chats of the project that has just been opened.
    pub(super) fn load_chats(&mut self) {
        // The programs work in the folder of the previous project.
        let ids: Vec<String> = self.chats.list().iter().map(|c| c.id.clone()).collect();
        for id in ids {
            if self.chats.is_running(&id) {
                self.chats.runtime_mut(&id).stopping = true;
                self.chats.state.cancel(&id);
            } else {
                self.close_session(&id);
            }
        }
        self.chats.files = Default::default();
        self.chats.files_read = None;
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
                    model.toasts.error(tr!("Чаты", "Chats"), e);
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

    pub(crate) fn restore_chat_settings(&mut self) {
        self.chats.models = self.setting("chatModels").unwrap_or_default();
        self.chats.known_models = self.setting("chatKnownModels").unwrap_or_default();
        let command = self.setting::<String>("chatCommand").unwrap_or_default();
        self.find_chat_program(command, false);
    }

    /// An empty command means that the program is looked for in the usual places.
    pub fn set_chat_command(&mut self, command: String, notify: bool) {
        let command = command.trim().to_string();
        self.save_setting("chatCommand", &command);
        self.find_chat_program(command, notify);
    }

    fn find_chat_program(&mut self, command: String, notify: bool) {
        self.chats.command = command.clone();
        self.chats.command_error = None;
        self.chats.checking = true;
        let wanted = command.clone();
        let check = move || chat::chat_check(&wanted);
        self.jobs.spawn_blocking(check, move |model, result| {
            if model.chats.command != command {
                return; // changed again meanwhile
            }
            model.chats.checking = false;
            match result {
                Ok(path) => {
                    if notify {
                        let text = trf!(
                            "Программа чата найдена: {path}",
                            "Chat program found: {path}"
                        );
                        model.toasts.success(text);
                    }
                    model.chats.command_path = Some(path);
                }
                Err(e) => {
                    model.chats.command_path = None;
                    // Nothing was asked for by name, so there is nothing to complain about.
                    let error = (!command.is_empty()).then(|| e.to_string());
                    model.chats.command_error = error;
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
        self.chats.open_ids.remove(index);
        self.viewer.leave(&Tab::Chat(id.to_string()));
        if !self.chats.is_busy(id) {
            self.close_session(id);
        }
    }

    /// For the toolbar button: goes to an unused chat if there is one, otherwise starts a new one.
    pub fn new_chat(&mut self) {
        if !self.chats.is_configured() {
            let text = tr!(
                "Программа чата не найдена, см. «Чат» → «История чатов»",
                "The chat program was not found, see “Chat” → “Chat history”"
            );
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
            title: tr!("Новый чат", "New chat").into(),
            session_id: None,
            past_sessions: Vec::new(),
            usage: None,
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
        self.close_chat_tab(id);
        self.chats.state.cancel(id);
        let current = self.chats.current.clone();
        if let Some(list) = current.and_then(|path| self.chats.by_project.get_mut(&path)) {
            list.retain(|chat| chat.id != id);
        }
        self.chats.runtime.remove(id);
        self.chats.save_current();
    }

    pub fn set_chat_access(&mut self, id: &str, access: ChatAccess) {
        self.update_chat(id, |chat| chat.access = access);
        let rt = self.chats.runtime_mut(id);
        let read_only = |access| access == ChatAccess::ReadOnly;
        if rt.started_as.map(read_only) == Some(read_only(access)) {
            let mode = protocol::set_mode(access.permission_mode());
            self.chats.state.send(id, &mode);
        } else {
            // What is forbidden for good is decided when the program starts.
            self.close_session(id);
        }
    }

    pub fn set_chat_model(&mut self, id: &str, wanted: Option<String>) {
        let line = protocol::set_model(wanted.as_deref());
        self.update_chat(id, |chat| chat.model = wanted);
        self.chats.state.send(id, &line);
    }

    pub fn set_chat_effort(&mut self, id: &str, effort: ChatEffort) {
        self.update_chat(id, |chat| chat.effort = effort);
        let line = protocol::set_effort(effort.as_arg());
        self.chats.state.send(id, &line);
    }

    fn update_chat(&mut self, id: &str, change: impl FnOnce(&mut Chat)) {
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
                    Err(e) => model.toasts.error(tr!("Изображение", "Image"), e),
                    Ok(image) if attachments.len() < MAX_ATTACHMENTS => attachments.push(image),
                    Ok(_) => {
                        model.toasts.warning(trf!(
                            "Не больше {MAX_ATTACHMENTS} изображений в одном сообщении",
                            "No more than {MAX_ATTACHMENTS} images in one message"
                        ));
                        break;
                    }
                }
            }
        });
    }

    /// Reads the names of the project's files, unless it was done just now.
    pub fn load_chat_files(&mut self) {
        let recent = |at: Instant| at.elapsed() < FILES_AGE;
        let Some(project) = self.chats.current.clone() else {
            return;
        };
        if self.chats.files_read.is_some_and(recent) {
            return;
        }
        self.chats.files_read = Some(Instant::now());
        self.jobs
            .spawn(fs::list_files(project.clone()), move |model, files| {
                if let Ok(files) = files
                    && model.chats.current.as_ref() == Some(&project)
                    && *model.chats.files != files
                {
                    model.chats.files = Arc::new(files);
                }
            });
    }

    // --- the program --------------------------------------------------------------------------

    /// Starts the chat's program, which then waits for messages.
    fn start_session(&mut self, project: &str, id: &str) {
        let Some(chat) = self.chats.find_mut(project, id) else {
            return;
        };
        let options = ChatOptions {
            project: project.to_string(),
            session_id: chat.session_id.clone(),
            access: chat.access,
            model: chat.model.clone(),
            effort: chat.effort,
            command: self.chats.command.clone(),
        };
        let process = self.chats.next_process;
        self.chats.next_process += 1;
        let access = options.access;
        let rt = self.chats.runtime_mut(id);
        rt.process = Some(process);
        rt.started_as = Some(access);
        rt.lost_session = false;
        rt.errors.clear();
        let session = self.chats.state.begin(id);
        self.chats.state.send(id, &protocol::start());

        let (event_project, event_chat) = (project.to_string(), id.to_string());
        let events = self.jobs.channel(move |model: &mut Model, event| {
            model.chat_event(&event_project, &event_chat, process, event);
        });
        let (project, id) = (project.to_string(), id.to_string());
        let work = chat::chat_run(options, session, events);
        self.jobs.spawn(work, move |model, result| {
            model.session_ended(&project, &id, process, result);
        });
    }

    /// Lets the chat's program finish. The conversation can be continued later.
    fn close_session(&mut self, id: &str) {
        if let Some(rt) = self.chats.runtime.get_mut(id) {
            (rt.process, rt.started_as) = (None, None);
        }
        if self.chats.drop_tasks(id) > 0 {
            let text = tr!(
                "Вместе с программой чата остановлены её агенты и фоновые команды",
                "Its agents and background commands were stopped together with the chat \
                 program"
            );
            self.toasts.warning(text);
        }
        if let Some(handle) = self.chats.state.close(id) {
            let work = async move {
                tokio::time::sleep(STOP_GRACE).await;
                handle.cancel();
            };
            self.jobs.spawn(work, |_, ()| {});
        }
    }

    /// As if nothing had been said for long.
    #[cfg(test)]
    pub fn close_idle_now(&mut self, id: &str) {
        let turn = self.chats.runtime_mut(id).turn;
        self.close_idle(id, turn);
    }

    /// Whether the chat's program is there.
    #[cfg(test)]
    pub fn has_program(&self, id: &str) -> bool {
        self.chats
            .runtime(id)
            .is_some_and(|rt| rt.process.is_some())
    }

    #[cfg(test)]
    pub fn close_session_now(&mut self, id: &str) {
        self.close_session(id);
    }

    /// Gets the program ready while the first message is still being written.
    pub fn prepare_chat(&mut self, id: &str) {
        let Some(project) = self.chats.current.clone() else {
            return;
        };
        if self.chat_blocked().is_some() {
            return;
        }
        let rt = self.chats.runtime_mut(id);
        if rt.process.is_none() && !rt.prepared {
            rt.prepared = true;
            self.start_session(&project, id);
            // The message may never be sent.
            self.close_when_idle(id);
        }
    }

    fn chat_event(&mut self, project: &str, id: &str, process: u64, event: TaskEvent) {
        let TaskEvent::Lines { lines } = event else {
            return;
        };
        for line in lines {
            let Some(rt) = self.chats.current_runtime(id, process) else {
                return;
            };
            if matches!(line.stream, Stream::Stdout) {
                for update in interpret(&line.text) {
                    self.chat_update(project, id, update);
                }
            } else if !line.text.trim().is_empty() {
                rt.errors.push(line.text);
                if rt.errors.len() > MAX_ERROR_LINES {
                    rt.errors.remove(0);
                }
            }
        }
    }

    fn chat_update(&mut self, project: &str, id: &str, update: Update) {
        let chats = &mut self.chats;
        match update {
            Update::Limits(limits) => {
                chats.limits = Some((limits, now_ms() / 1000));
                chats.limits_wanted = false;
            }
            Update::LimitsChanged => self.ask_limits(id, Duration::from_secs(60)),
            Update::Memory(memory) => chats.runtime_mut(id).memory = Some(memory),
            Update::Ready { commands, models } => {
                chats.commands = commands;
                if !models.is_empty() && chats.known_models != models {
                    chats.known_models = models;
                    let models = self.chats.known_models.clone();
                    self.save_setting("chatKnownModels", models);
                }
                self.ask_limits(id, Duration::from_secs(30));
                self.chats.state.send(id, &protocol::ask_memory());
            }
            // Saved at once: without it an interrupted conversation could not be continued.
            Update::Session(session) => {
                if let Some(chat) = chats.find_mut(project, id)
                    && chat.session_id.as_ref() != Some(&session)
                {
                    chat.change_session(Some(session));
                    chats.save(project);
                }
            }
            Update::Mode(mode) => {
                let access = ChatAccess::from_mode(&mode);
                if let (Some(access), Some(chat)) = (access, chats.find_mut(project, id))
                    && chat.access != access
                    && chat.access != ChatAccess::ReadOnly
                {
                    chat.access = access;
                    chats.save(project);
                }
            }
            Update::StreamReset => {
                let rt = chats.runtime_mut(id);
                // The program may also start an answer by itself, when a command it left
                // running has ended.
                rt.running = true;
                rt.started.get_or_insert_with(Instant::now);
                rt.streaming.clear();
                rt.thinking.clear();
            }
            Update::StreamDelta(text) => chats.runtime_mut(id).streaming.push_str(&text),
            Update::ThinkingDelta(text) => chats.runtime_mut(id).thinking.push_str(&text),
            Update::Item(item) => {
                if let Some(tool) = &item.tool_id {
                    chats.runtime_mut(id).active_tools.insert(tool.clone());
                }
                chats.add_item(project, id, item);
            }
            Update::ToolResult {
                id: tool,
                text,
                failed,
                diff,
            } => {
                chats.runtime_mut(id).active_tools.remove(&tool);
                let changed = diff.is_some();
                chats.tool_result(project, id, &tool, |item| {
                    (item.result, item.failed, item.diff) = (Some(text), failed, diff);
                });
                if changed && self.project.path() == Some(project) {
                    self.reload_active_file();
                }
            }
            Update::Launched(tool) => {
                chats.runtime_mut(id).active_tools.remove(&tool);
            }
            Update::Inside(call, update) => self.agent_step(project, id, &call, *update),
            Update::Task(update) => self.chat_task(project, id, update),
            Update::NotStopped { id: task, error } => {
                let mut tasks = chats.runtime_mut(id).tasks.iter_mut();
                // Otherwise it has ended by itself just before.
                if let Some(task) = tasks.find(|t| t.id == task) {
                    task.stopping = false;
                    self.toasts
                        .error(tr!("Остановка задачи", "Stopping the task"), error);
                }
            }
            Update::Request(request) => self.chat_asks(project, id, request),
            Update::RequestGone(request) => {
                let requests = &mut chats.runtime_mut(id).requests;
                requests.retain(|pending| pending.request.id != request);
            }
            Update::Cleared => {
                let text = tr!(
                    "Контекст очищен: дальше чат не помнит того, что было выше.",
                    "The context is cleared: from here on the chat does not remember what \
                     was above."
                );
                chats.add_item(project, id, Item::new(ItemKind::Info, text));
            }
            Update::Refused(error) => self.toasts.error(tr!("Чат", "Chat"), error),
            Update::Done {
                error: Some(error), ..
            } if error.contains(LOST_SESSION) => {
                // Its program ends now, see `session_ended`.
                chats.runtime_mut(id).lost_session = true;
                if let Some(chat) = chats.find_mut(project, id) {
                    chat.change_session(None);
                }
                chats.save(project);
            }
            Update::Done {
                text,
                error,
                aborted,
            } => self.answer_done(project, id, text, error, aborted),
        }
    }

    /// Something an agent has done, kept with the call that has sent it.
    fn agent_step(&mut self, project: &str, id: &str, call: &str, update: Update) {
        match update {
            Update::Item(item) => self.chats.tool_result(project, id, call, |call| {
                chat_tasks::add_step(call, item);
            }),
            Update::ToolResult {
                id: tool,
                text,
                failed,
                diff,
            } => {
                let changed = diff.is_some();
                self.chats.tool_result(project, id, &tool, |step| {
                    let text = shorten(&text, MAX_STEP_CHARS);
                    (step.result, step.failed, step.diff) = (Some(text), failed, diff);
                });
                if changed && self.project.path() == Some(project) {
                    self.reload_active_file();
                }
            }
            _ => {}
        }
    }

    fn chat_task(&mut self, project: &str, id: &str, update: TaskUpdate) {
        let tasks = &mut self.chats.runtime_mut(id).tasks;
        match update {
            TaskUpdate::Started(started) => {
                let (call, agent) = (started.call.clone(), started.agent);
                // The same one may be started again.
                tasks.retain(|task| task.id != started.id);
                tasks.push(Task {
                    id: started.id,
                    call: started.call,
                    kind: started.kind,
                    title: started.title,
                    background: started.background,
                    started: Instant::now(),
                    doing: String::new(),
                    stopping: false,
                    counted: None,
                });
                if agent.is_some() {
                    self.chats
                        .tool_result(project, id, &call, |call| call.agent = agent);
                }
            }
            TaskUpdate::Progress { id: task, doing } => {
                let Some(task) = tasks.iter_mut().find(|t| t.id == task) else {
                    return;
                };
                task.doing = doing;
                let recent = task.counted.is_some_and(|at| at.elapsed() < COUNT_AGE);
                if task.kind == Kind::Agent && !recent {
                    task.counted = Some(Instant::now());
                    let (agent, call) = (task.id.clone(), task.call.clone());
                    self.count_usage(project, id, agent, call, Duration::ZERO);
                }
            }
            TaskUpdate::Moved(id) => {
                if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
                    task.background = true;
                }
            }
            TaskUpdate::Alive(alive) => {
                let gone = |task: &mut Task| task.background && !alive.contains(&task.id);
                let gone: Vec<Task> = tasks.extract_if(.., gone).collect();
                for task in gone {
                    self.chats
                        .task_ended(project, id, &task, Outcome::Done, "", None);
                }
            }
            TaskUpdate::Ended {
                id: ended,
                outcome,
                summary,
                output,
                duration_ms,
            } => {
                let Some(index) = tasks.iter().position(|task| task.id == ended) else {
                    return;
                };
                let task = tasks.remove(index);
                self.chats.runtime_mut(id).counted = None;
                self.chats
                    .task_ended(project, id, &task, outcome, &summary, duration_ms);
                self.chats.save(project);
                if task.kind == Kind::Agent {
                    // The last lines of the record may still be on their way.
                    self.count_usage(project, id, ended, task.call, COUNT_WAIT);
                } else if task.kind == Kind::Command && task.background {
                    self.read_output(project, id, task.call, output);
                }
                self.refresh_after_chat(project);
            }
        }
    }

    /// Counts the tokens of the whole chat if that is due: called again and again while it is
    /// shown.
    pub fn count_chat_usage(&mut self, id: &str) {
        let Some(project) = self.chats.current.clone() else {
            return;
        };
        let busy = self.chats.is_busy(id);
        let Some(chat) = self.chats.get(id) else {
            return;
        };
        let sessions = chat.past_sessions.iter().chain(&chat.session_id);
        let sessions: Vec<String> = sessions.cloned().collect();
        let rt = self.chats.runtime_mut(id);
        let fresh = (rt.counted).is_some_and(|at| !busy || at.elapsed() < CHAT_COUNT_AGE);
        if fresh || rt.counting || sessions.is_empty() {
            return;
        }
        (rt.counted, rt.counting) = (Some(Instant::now()), true);
        let work = async move {
            // The last lines of the record may still be on their way.
            tokio::time::sleep(COUNT_WAIT).await;
            let count = move || chat::chat_usage(&sessions);
            tokio::task::spawn_blocking(count).await.ok().flatten()
        };
        let id = id.to_string();
        self.jobs.spawn(work, move |model, usage| {
            if let Some(rt) = model.chats.runtime.get_mut(&id) {
                rt.counting = false;
            }
            let Some(usage) = usage else {
                return;
            };
            // Less than before means that a part of the records is gone.
            if let Some(chat) = model.chats.find_mut(&project, &id)
                && (chat.usage).is_none_or(|known| known.all.total() < usage.all.total())
            {
                chat.usage = Some(usage);
                model.chats.save(&project);
            }
        });
    }

    /// Finds out what an agent has used. What the program tells about it is only the size of the
    /// agent's conversation, but it keeps a record of every request.
    fn count_usage(
        &mut self,
        project: &str,
        id: &str,
        agent: String,
        call: String,
        wait: Duration,
    ) {
        let chat = self.chats.find_mut(project, id);
        let Some(session) = chat.and_then(|chat| chat.session_id.clone()) else {
            return;
        };
        let work = async move {
            tokio::time::sleep(wait).await;
            let count = move || chat::agent_usage(&session, &agent);
            tokio::task::spawn_blocking(count).await.ok().flatten()
        };
        let (project, id) = (project.to_string(), id.to_string());
        self.jobs.spawn(work, move |model, usage| {
            if usage.is_some() {
                model
                    .chats
                    .tool_result(&project, &id, &call, |call| call.usage = usage);
                model.chats.save(&project);
            }
        });
    }

    /// Shows the end of what a command in the background has written.
    fn read_output(&mut self, project: &str, id: &str, call: String, output: String) {
        let (project, id) = (project.to_string(), id.to_string());
        self.jobs.spawn_blocking(
            move || fs::read_end(Path::new(&output), MAX_OUTPUT),
            move |model, text| {
                let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
                    return;
                };
                model.chats.tool_result(&project, &id, &call, |call| {
                    let end = call.result.take().unwrap_or_default();
                    call.result = Some(format!("{}\n\n{end}", text.trim_end()));
                });
                model.chats.save(&project);
            },
        );
    }

    /// Stops one agent or command; the answer goes on.
    pub fn stop_chat_task(&mut self, id: &str, task: &str) {
        let mut tasks = self.chats.runtime_mut(id).tasks.iter_mut();
        if let Some(task) = tasks.find(|t| t.id == task && !t.stopping) {
            task.stopping = true;
            let line = protocol::stop_task(&task.id);
            self.chats.state.send(id, &line);
        }
    }

    fn answer_done(
        &mut self,
        project: &str,
        id: &str,
        text: String,
        error: Option<String>,
        aborted: bool,
    ) {
        let chats = &mut self.chats;
        chats.end_answer(project, id);
        let good = error.is_none() && !aborted;
        if let Some(error) = error {
            chats.add_error(project, id, error);
        } else if aborted {
            chats.add_item(project, id, Item::new(ItemKind::Info, stopped()));
        } else if !text.trim().is_empty() {
            chats.add_item(project, id, Item::new(ItemKind::Assistant, text));
        }
        chats.save(project);
        self.refresh_after_chat(project);
        match self.chats.runtime_mut(id).queue.pop_front() {
            Some(message) if good => self.deliver(project, id, message),
            Some(message) => {
                self.chats.runtime_mut(id).queue.push_front(message);
                self.chats.return_queue(id);
            }
            None => {}
        }
        self.ask_limits(id, Duration::from_secs(5));
        self.chats.state.send(id, &protocol::ask_memory());
        self.close_when_idle(id);
    }

    /// Asks what is left of the plan, unless it was done less than `age` ago.
    fn ask_limits(&mut self, id: &str, age: Duration) {
        let chats = &mut self.chats;
        if chats.limits_asked.is_some_and(|at| at.elapsed() < age) {
            return;
        }
        if chats.state.send(id, &protocol::ask_limits()) {
            chats.limits_asked = Some(Instant::now());
            chats.limits_wanted = true;
        }
    }

    /// Asks for the limits now, for which the program may have to be started.
    pub fn refresh_limits(&mut self, id: &str) {
        let Some(project) = self.chats.current.clone() else {
            return;
        };
        if self.chat_blocked().is_some() {
            return;
        }
        if self.chats.runtime_mut(id).process.is_some() {
            return self.ask_limits(id, Duration::ZERO);
        }
        // It is asked for as soon as the program is ready.
        self.chats.limits_asked = None;
        self.start_session(&project, id);
        self.close_when_idle(id);
    }

    fn close_when_idle(&mut self, id: &str) {
        let turn = self.chats.runtime_mut(id).turn;
        let id = id.to_string();
        let wait = async { tokio::time::sleep(IDLE_LIMIT).await };
        self.jobs
            .spawn(wait, move |model, ()| model.close_idle(&id, turn));
    }

    /// Nothing has been answered for long since this turn.
    pub(super) fn close_idle(&mut self, id: &str, turn: u64) {
        let rt = self.chats.runtime(id);
        if rt.is_none_or(|rt| rt.running || rt.turn != turn) {
            return;
        }
        // Ending the program would end what it has left running.
        if self.chats.has_background_tasks(id) {
            return self.close_when_idle(id);
        }
        self.close_session(id);
        // A draft left in the field must not start it again; sending will.
        self.chats.runtime_mut(id).prepared = true;
    }

    /// The agent may have changed files in the project.
    fn refresh_after_chat(&mut self, project: &str) {
        if self.project.path() == Some(project) {
            self.refresh_git_status();
            self.refresh_tree();
            self.reload_active_file();
        }
    }

    fn session_ended(&mut self, project: &str, id: &str, process: u64, result: AppResult<ChatEnd>) {
        let Some(rt) = self.chats.current_runtime(id, process) else {
            return; // closed, or the chat was removed
        };
        (rt.process, rt.started_as) = (None, None);
        let errors = std::mem::take(&mut rt.errors).join("\n");
        let running = rt.running;
        self.chats.drop_tasks(id);
        let rt = self.chats.runtime_mut(id);
        if !running {
            return;
        }
        if std::mem::take(&mut rt.lost_session)
            && let Some(message) = rt.unanswered.take()
        {
            let text = tr!(
                "Программа больше не хранит этот разговор, поэтому начат новый: того, что \
                        было выше, чат не помнит.",
                "The program no longer keeps this conversation, so a new one has begun: the \
                 chat does not remember what was above."
            );
            self.chats
                .add_item(project, id, Item::new(ItemKind::Info, text));
            self.start_session(project, id);
            self.chats.state.send(id, &message);
            self.chats.runtime_mut(id).unanswered = Some(message);
            return;
        }
        self.chats.end_answer(project, id);
        match result {
            Ok(end) if end.cancelled => {
                self.chats
                    .add_item(project, id, Item::new(ItemKind::Info, stopped()));
            }
            Ok(end) => {
                let code = end.exit_code.map_or("?".into(), |code| code.to_string());
                let text = if errors.is_empty() {
                    trf!(
                        "Программа чата завершилась с кодом {code} без ответа.",
                        "The chat program exited with code {code} without a response."
                    )
                } else {
                    errors
                };
                self.chats.add_error(project, id, text);
            }
            Err(e) => {
                self.chats.add_error(project, id, e.to_string());
                self.toasts.error(tr!("Чат", "Chat"), e);
            }
        }
        self.chats.return_queue(id);
        self.chats.save(project);
        self.refresh_after_chat(project);
    }

    // --- decisions ----------------------------------------------------------------------------

    fn chat_asks(&mut self, project: &str, id: &str, request: Request) {
        let mut pending = Pending {
            request,
            diff: None,
            answers: Vec::new(),
            comment: String::new(),
        };
        pending.answers = vec![Answer::default(); pending.questions().len()];
        let request = &pending.request;
        if matches!(request.tool.as_str(), "Edit" | "Write") {
            let (project, tool) = (project.to_string(), request.tool.clone());
            let (input, wanted) = (request.input.clone(), request.id.clone());
            let chat = id.to_string();
            self.jobs.spawn_blocking(
                move || preview(&project, &tool, &input),
                move |model, diff| {
                    let mut requests = model.chats.runtime_mut(&chat).requests.iter_mut();
                    if let Some(pending) = requests.find(|p| p.request.id == wanted) {
                        pending.diff = diff;
                    }
                },
            );
        }
        self.chats.runtime_mut(id).requests.push_back(pending);
        if self.viewer.active != Tab::Chat(id.to_string())
            && let Some(chat) = self.chats.get(id)
        {
            let text = trf!(
                "Чат «{}» ждёт вашего ответа",
                "Chat “{}” is waiting for your answer",
                chat.title
            );
            self.toasts.warning(text);
        }
    }

    /// Applies a line as if the chat's program had printed it.
    #[cfg(test)]
    pub fn ask_for_test(&mut self, id: &str, line: &str) {
        let project = self.chats.current.clone().unwrap();
        for update in interpret(line) {
            self.chat_update(&project, id, update);
        }
    }

    /// Answers the oldest question of the program.
    pub fn decide(&mut self, id: &str, decision: Decision) {
        if let Some(pending) = self.chats.runtime_mut(id).requests.pop_front() {
            let line = pending.request.respond(&decision);
            self.chats.state.send(id, &line);
        }
    }

    // --- messages -----------------------------------------------------------------------------

    /// Whether the chat's draft can be sent.
    pub fn can_send(&self, id: &str) -> bool {
        self.chat_blocked().is_none()
            && self.chats.runtime(id).is_some_and(|rt| {
                !rt.stopping && !(rt.draft.trim().is_empty() && rt.attachments.is_empty())
            })
    }

    /// Sends the chat's draft, or keeps it until the current answer is over.
    pub fn send_message(&mut self, id: &str) {
        let Some(project) = self.chats.current.clone().filter(|_| self.can_send(id)) else {
            return;
        };
        let rt = self.chats.runtime_mut(id);
        let message = Outgoing {
            text: std::mem::take(&mut rt.draft).trim().to_string(),
            attachments: std::mem::take(&mut rt.attachments),
        };
        if rt.running {
            rt.queue.push_back(message);
        } else {
            self.deliver(&project, id, message);
        }
    }

    /// Takes a waiting message back into the text box.
    pub fn unqueue(&mut self, id: &str, index: usize) {
        let rt = self.chats.runtime_mut(id);
        if let Some(message) = rt.queue.remove(index) {
            let texts = [message.text, std::mem::take(&mut rt.draft)];
            let texts = texts.into_iter().filter(|text| !text.is_empty());
            rt.draft = texts.collect::<Vec<_>>().join("\n\n");
            rt.attachments.extend(message.attachments);
        }
    }

    fn deliver(&mut self, project: &str, id: &str, message: Outgoing) {
        let mut item = Item::new(ItemKind::User, message.text.clone());
        // Only the small previews are kept in the history, not the full pictures.
        let previews = message
            .attachments
            .iter()
            .map(|image| image.preview.clone());
        item.images = previews.collect();
        let Some(chat) = self.chats.find_mut(project, id) else {
            return;
        };
        if chat.items.is_empty() {
            let first_line = message
                .text
                .lines()
                .next()
                .unwrap_or(tr!("Изображение", "Image"));
            chat.title = shorten(first_line, MAX_TITLE_CHARS);
        }
        self.chats.add_item(project, id, item);
        self.chats.save(project);

        let images = message.attachments.into_iter().map(|image| image.image);
        let images: Vec<_> = images.collect();
        let line = match chat::user_message(&message.text, &images) {
            Ok(line) => line,
            Err(e) => {
                self.chats.add_error(project, id, e.to_string());
                return self.chats.save(project);
            }
        };
        let rt = self.chats.runtime_mut(id);
        (rt.running, rt.stopping, rt.prepared) = (true, false, false);
        rt.started = Some(Instant::now());
        rt.turn += 1;
        rt.streaming.clear();
        rt.thinking.clear();
        if rt.process.is_none() || !self.chats.state.send(id, &line) {
            self.start_session(project, id);
            self.chats.state.send(id, &line);
        }
        self.chats.runtime_mut(id).unanswered = Some(line);
    }

    pub fn stop_chat(&mut self, id: &str) {
        let rt = self.chats.runtime.get_mut(id);
        let Some(rt) = rt.filter(|rt| rt.running && !rt.stopping) else {
            return;
        };
        rt.stopping = true;
        rt.requests.clear();
        let turn = rt.turn;
        self.chats.state.send(id, &protocol::interrupt());
        let id = id.to_string();
        let wait = async { tokio::time::sleep(STOP_GRACE).await };
        self.jobs.spawn(wait, move |model, ()| {
            let rt = model.chats.runtime(&id);
            if rt.is_some_and(|rt| rt.stopping && rt.turn == turn) {
                model.chats.state.cancel(&id);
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
        let ids: Vec<String> = self.chats.runtime.keys().cloned().collect();
        for id in ids {
            self.chats.drop_tasks(&id);
        }
        for (project, id) in running {
            self.chats.end_answer(&project, &id);
            self.chats
                .add_item(&project, &id, Item::new(ItemKind::Info, stopped()));
            self.chats.save(&project);
        }
    }
}
