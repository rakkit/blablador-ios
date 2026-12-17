//! The window: chats on the left, the open chat in the middle, the composer at the bottom, and the
//! Settings, Knowledge and Memory windows.

use crate::api::Api;
use crate::chat::{self, Approval, Ask, Event, Events, Turn};
use crate::effort;
use crate::knowledge::{self, KnowledgeBase};
use crate::markdown;
use crate::model::{self, Attachment, Conversation, Message, MemoryStore, Role, Settings, StepState};
use crate::media::{self, Mode};
use crate::{audio, clipboard, extract, storage};
use eframe::egui::{self, Color32, Key, RichText};
use egui_commonmark::CommonMarkCache;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use uuid::Uuid;

struct PendingApproval {
    chat: Uuid,
    ask: Ask,
    reply: Option<oneshot::Sender<Approval>>,
}

/// Things a click asks for while the chat is being drawn, done afterwards.
enum Action {
    Regenerate,
    Copy(String),
    /// Read a reply aloud with Drama 3: its id and text.
    ReadAloud(Uuid, String),
    /// Play a saved sound file.
    Play(String),
    StopPlaying,
    /// Open a video in the system's player.
    OpenVideo(String),
    /// Save a file of media/ where the user chooses, with this name.
    SaveAs(String, String),
    /// An idea on the empty chat was clicked.
    Idea(crate::ideas::Do),
    /// "More ideas" / "Fewer ideas".
    AllIdeas(bool),
}

pub struct App {
    runtime: tokio::runtime::Runtime,
    events: Events,
    receiver: Receiver<Event>,
    settings: Settings,
    api_key: String,
    key_draft: String,
    chats: Vec<Conversation>,
    current: Option<Uuid>,
    /// Replies being written, by chat: the reply's id and its task.
    running: HashMap<Uuid, (Uuid, tokio::task::JoinHandle<()>)>,
    models: Vec<String>,
    input: String,
    attachments: Vec<Attachment>,
    /// A ⌘V with an attachment on the clipboard was seen by `raw_input_hook`, before egui-winit dropped it.
    pasted: bool,
    memory: Arc<Mutex<MemoryStore>>,
    bases: Vec<KnowledgeBase>,
    knowledge_progress: HashMap<Uuid, String>,
    approvals: Vec<PendingApproval>,
    /// Chats where the user chose "Allow for this chat".
    allowed_chats: HashSet<Uuid>,
    /// Questions asked aside (/btw) and their answers, shown above the composer.
    asides: Vec<crate::aside::Aside>,
    /// What the reply of each chat that keeps running must be told about asides asked meanwhile; the running
    /// turn shares it.
    aside_questions: Arc<Mutex<HashMap<Uuid, Vec<String>>>>,
    show_settings: bool,
    /// Settings opened by itself because there was no key; it closes again when a key arrives by the hand-off.
    settings_for_missing_key: bool,
    /// "Get a Blablador API key" while it waits for the approval in the browser.
    key_request: Option<crate::handoff::KeyRequest>,
    key_events: Option<std::sync::mpsc::Receiver<crate::handoff::Event>>,
    show_memory: bool,
    show_knowledge: bool,
    /// MCP servers, and the window that manages them.
    mcp: crate::mcp::Library,
    mcp_window: crate::mcp::Window,
    /// Telegram in Settings: bla answering in a Telegram chat.
    telegram: crate::telegram::Telegram,
    /// A newer release, shown at the top with its tagline.
    update_check: crate::update::Update,
    mapper: crate::mapper::Mapper,
    audit: crate::audit::Audit,
    /// `/proof`: bla answering a proof chat, and the chat and message it writes into, with the version last written.
    proof: crate::proof::Proof,
    proof_answer: Option<(Uuid, Uuid, u64)>,
    /// A message for bla waiting for `update`, which has the context it needs.
    proof_pending: Option<String>,
    /// The ideas shown on an empty chat (indexes into `ideas::all()`), and whether all of them are.
    ideas: Vec<usize>,
    all_ideas: bool,
    /// Picked once, so it doesn't change under the user's eyes.
    salutation: &'static str,
    proteins: crate::proteins::Proteins,
    new_memory: String,
    new_base: String,
    renaming: Option<(Uuid, String)>,
    error: Option<String>,
    /// A short confirmation after a / command, such as "Web search is on", and when it was shown.
    notice: Option<(String, std::time::Instant)>,
    /// A / command waiting for `update`, which has the context its windows and dialogs need.
    pending_command: Option<crate::commands::Command>,
    /// Up in an empty message box brought back this message to edit: sending replaces it and what came after.
    editing: Option<Uuid>,
    /// The chat and message the running audit writes its answer into, and the version last written.
    audit_answer: Option<(Uuid, Uuid, u64)>,
    /// "Delete all chats" is waiting for its confirmation.
    confirm_delete_all: bool,
    /// "Forget everything" is waiting for its confirmation.
    confirm_forget_everything: bool,
    markdown: CommonMarkCache,
    /// The last first-token times of each model, for the dot by the model picker.
    congestion: crate::timing::Congestion,
    /// The reply mode, and the chat it was chosen in: another chat starts in Text.
    mode: Mode,
    mode_chat: Option<Uuid>,
    /// Pictures of the chats as textures, by file name; None when one can't be read.
    textures: HashMap<String, Option<egui::TextureHandle>>,
    /// Dictation: the microphone while it records, then Whisper.
    recorder: Option<audio::Recorder>,
    transcribing: bool,
    /// What is playing (a sound file's name, or "read-<id>" for a reply read aloud) and its player.
    player: Option<(String, audio::Player)>,
    /// Talking with Blablador (/talk): the open microphone, the reply to say when it is written, and the words
    /// said lately, for the echo test.
    talk: Option<audio::Talk>,
    talk_reply: Option<Uuid>,
    talk_said: Vec<String>,
    talk_busy: bool,
    /// The next reply is to a spoken question.
    spoken_next: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, runtime: tokio::runtime::Runtime) -> App {
        let (sender, receiver) = std::sync::mpsc::channel();
        let settings = Settings::load();
        cc.egui_ctx.set_visuals(if settings.dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        add_system_fonts(&cc.egui_ctx);
        let api_key = storage::api_key();
        let mut app = App {
            runtime,
            events: Events { sender, context: cc.egui_ctx.clone() },
            receiver,
            show_settings: api_key.is_empty() && std::env::var_os("BLABLADOR_INPUT_PROBE").is_none(),
            settings_for_missing_key: api_key.is_empty() && std::env::var_os("BLABLADOR_INPUT_PROBE").is_none(),
            key_request: None,
            key_events: None,
            telegram: Default::default(),
            update_check: Default::default(),
            key_draft: api_key.clone(),
            api_key,
            settings,
            chats: model::load_chats(),
            current: None,
            running: HashMap::new(),
            models: vec![],
            input: String::new(),
            attachments: vec![],
            pasted: false,
            memory: Arc::new(Mutex::new(MemoryStore::load())),
            bases: knowledge::load_bases(),
            knowledge_progress: HashMap::new(),
            approvals: vec![],
            allowed_chats: HashSet::new(),
            asides: vec![],
            aside_questions: Arc::new(Mutex::new(HashMap::new())),
            show_memory: false,
            show_knowledge: false,
            mcp: crate::mcp::Library::load(cc.egui_ctx.clone()),
            mcp_window: Default::default(),
            mapper: Default::default(),
            notice: None,
            pending_command: None,
            editing: None,
            audit_answer: None,
            audit: Default::default(),
            proof: Default::default(),
            proof_answer: None,
            proof_pending: None,
            ideas: crate::ideas::pick(6, &mut rand::thread_rng()),
            all_ideas: false,
            salutation: crate::ideas::greeting(chrono::Timelike::hour(&chrono::Local::now()), &mut rand::thread_rng()),
            proteins: Default::default(),
            new_memory: String::new(),
            new_base: String::new(),
            renaming: None,
            error: None,
            confirm_delete_all: false,
            confirm_forget_everything: false,
            markdown: CommonMarkCache::default(),
            congestion: Default::default(),
            mode: Mode::Text,
            mode_chat: None,
            textures: HashMap::new(),
            recorder: None,
            transcribing: false,
            player: None,
            talk: None,
            talk_reply: None,
            talk_said: Vec::new(),
            talk_busy: false,
            spoken_next: false,
        };
        media::clear_decrypted();
        // Files no chat names any more are leftovers of a disappearing chat or of a quit between saving a file
        // and saving its chat: removed at start so nothing stays unaccounted for.
        let named: std::collections::HashSet<String> = app.chats.iter().flat_map(|c| c.media()).collect();
        media::sweep(&named);
        crate::knowledge::sweep(&app.bases);
        app.current = app.chats.first().map(|c| c.id);
        app.load_models();
        app
    }

    /// "Good morning, Name", or the greeting alone before the name is known.
    fn greeting_line(&self) -> String {
        if self.settings.user_name.is_empty() { self.salutation.to_string() } else { format!("{}, {}", self.salutation, self.settings.user_name) }
    }

    fn api(&self) -> Api {
        Api::new(&self.settings.endpoint, &self.api_key, self.settings.timeout_minutes)
    }

    fn load_models(&self) {
        let api = self.api();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let models = api.models().await.map_err(|e| format!("{e:#}"));
            events.send(Event::Models(models));
            events.send(Event::UserName(api.user_name().await));
        });
    }

    fn chat(&self, id: Uuid) -> Option<&Conversation> {
        self.chats.iter().find(|c| c.id == id)
    }

    fn chat_mut(&mut self, id: Uuid) -> Option<&mut Conversation> {
        self.chats.iter_mut().find(|c| c.id == id)
    }

    fn save_chats(&self) {
        model::save_chats(&self.chats);
    }

    fn new_chat(&mut self) {
        // Leaving a disappearing chat throws it away: it was never saved in the first place.
        self.delete_ephemeral();
        // An empty chat is reused rather than piling up.
        if let Some(empty) = self.chats.iter().find(|c| c.messages.is_empty()) {
            self.current = Some(empty.id);
            return;
        }
        let chat = Conversation::new();
        self.current = Some(chat.id);
        self.chats.insert(0, chat);
    }

    /// Starts a chat that leaves no trace: nothing is saved, not listed, not searched and nothing learned
    /// from it. It goes when the user starts another chat or closes the app.
    fn new_disappearing_chat(&mut self) {
        self.delete_ephemeral();
        let mut chat = Conversation::new();
        chat.ephemeral = true;
        chat.title = "Disappearing chat".into();
        self.current = Some(chat.id);
        self.chats.insert(0, chat);
    }

    /// Removes the disappearing chats, stopping what they were doing.
    fn delete_ephemeral(&mut self) {
        let going: Vec<Uuid> = self.chats.iter().filter(|c| c.ephemeral).map(|c| c.id).collect();
        if going.is_empty() {
            return;
        }
        for id in &going {
            self.stop(*id);
            self.delete_media_of(*id);
            self.asides.retain(|a| a.chat != *id);
            self.aside_questions.lock().unwrap().remove(id);
        }
        self.chats.retain(|c| !c.ephemeral);
        if self.current.is_some_and(|id| going.contains(&id)) {
            self.current = self.chats.first().map(|c| c.id);
        }
        self.save_chats();
    }

    /// Deletes the pictures, sound and videos a chat made or was sent.
    fn delete_media_of(&mut self, id: Uuid) {
        for name in self.chat(id).map(|c| c.media()).unwrap_or_default() {
            media::delete(&name);
            self.textures.remove(&name);
        }
    }

    /// The open chat is a disappearing one.
    fn is_disappearing(&self) -> bool {
        self.current.and_then(|id| self.chat(id)).is_some_and(|c| c.ephemeral)
    }

    /// The open chat read outside content: memory changes are refused in it until the user unlocks them.
    fn is_memory_locked(&self) -> bool {
        self.current.and_then(|id| self.chat(id)).is_some_and(|c| c.memory_locked)
    }

    /// Lifts the memory lock of the open chat.
    fn unlock_memory(&mut self) {
        let Some(id) = self.current else { return };
        if let Some(chat) = self.chat_mut(id) {
            chat.memory_locked = false;
        }
        self.save_chats();
    }

    /// Writes what a feature did into the chat history, so a protein job or a mapped room is in the history
    /// next to the questions asked around it, not only in its own window.
    fn record(&mut self, question: Option<String>, answer: String) {
        if self.current.is_none_or(|id| self.chat(id).is_none()) {
            self.new_chat();
        }
        let id = self.current.unwrap();
        let title = question.clone();
        let Some(chat) = self.chat_mut(id) else { return };
        if let Some(question) = question {
            chat.messages.push(Message::new(Role::User, question));
        }
        chat.messages.push(Message::new(Role::Assistant, answer));
        chat.updated = chrono::Utc::now();
        if chat.title == "New chat" {
            if let Some(title) = title {
                chat.title = title.chars().take(60).collect();
            }
        }
        self.save_chats();
    }

    /// Carries out a / command, as clicking the side panel or the toolbar would.
    fn run_command(&mut self, ctx: &egui::Context, command: crate::commands::Command) {
        use crate::commands::Command;
        let flip = |value: &mut bool, to: Option<bool>| {
            *value = to.unwrap_or(!*value);
            *value
        };
        let say = |on: bool, what: &str| format!("{what} is {}", if on { "on" } else { "off" });
        let notice = match command {
            Command::Files => {
                if let Some(paths) = rfd::FileDialog::new().pick_files() {
                    self.attach(paths);
                }
                None
            }
            Command::Paste => (!self.paste_attachment()).then(|| "Nothing to attach on the clipboard".to_string()),
            Command::Web(to) => Some(say(flip(&mut self.settings.web_search, to), "Web search")),
            Command::Memory(to) => Some(say(flip(&mut self.settings.memory, to), "Memory")),
            Command::Commands(to) => {
                if self.settings.workspace.is_none() {
                    Some("Choose a folder first: /folder PATH".to_string())
                } else {
                    Some(say(flip(&mut self.settings.commands, to), "Running commands"))
                }
            }
            Command::AskMode(mode) => {
                self.settings.ask_mode = mode.to_string();
                Some(match mode {
                    "yolo" => "Yolo: commands run without asking",
                    "careful" => "Careful: commands that change something ask first",
                    _ => "Default: only commands that can't be undone ask first",
                }
                .to_string())
            }
            Command::MemoryWindow => {
                self.show_memory = true;
                None
            }
            Command::Knowledge => {
                self.show_knowledge = true;
                None
            }
            Command::Settings | Command::Telegram => {
                self.show_settings = true;
                None
            }
            Command::Connect => {
                self.mcp_window.open = true;
                None
            }
            Command::Room => {
                self.mapper.open = true;
                None
            }
            Command::Proteins => {
                self.proteins.open = true;
                None
            }
            Command::Audit(arg) => self.audit_command(ctx, &arg),
            Command::Proof(arg) => {
                let request = if arg.trim().is_empty() { "/proof".to_string() } else { format!("/proof {}", arg.trim()) };
                self.proof_in_chat(ctx, request)
            }
            Command::Mode(mode, ask) => {
                self.mode = mode;
                self.mode_chat = self.current;
                if !ask.trim().is_empty() {
                    self.input = ask;
                    self.send();
                    None
                } else {
                    Some(format!("{} mode", mode.name()))
                }
            }
            Command::Talk(to) => {
                let on = to.unwrap_or(self.talk.is_none());
                self.set_talk(on);
                Some(if self.talk.is_some() { "Talking: say something, Blablador answers out loud".into() } else { "Talking is off".into() })
            }
            Command::Folder(path) => {
                let folder = if std::path::Path::new(&path).is_dir() { Some(std::path::PathBuf::from(&path)) } else { rfd::FileDialog::new().pick_folder() };
                folder.map(|f| {
                    self.settings.workspace = Some(f.display().to_string());
                    format!("Commands run in {}", f.display())
                })
            }
        };
        self.settings.save();
        if let Some(text) = notice {
            self.notice = Some((text, std::time::Instant::now()));
        }
    }

    /// `/audit [folder | stop | resume]`. Starting asks for the folder unless one is typed, then puts the request
    /// and its answer in the open chat; the answer is the audit's steps as they happen, then its report.
    fn audit_command(&mut self, ctx: &egui::Context, arg: &str) -> Option<String> {
        match arg.trim() {
            "stop" => {
                if !self.audit.running() {
                    return Some("No audit is running".into());
                }
                self.audit.stop();
                return Some("Stopping after the jobs that are running…".into());
            }
            "resume" => {
                if !self.audit.resumable() {
                    return Some("There is no stopped audit to carry on".into());
                }
                // One audit at a time on this machine, as for a new one (and as the Mac app checks).
                if self.audit.running() {
                    return Some("An audit is already running; /audit stop stops it".into());
                }
                if let Some(folder) = crate::audit::running_elsewhere() {
                    return Some(format!("Another audit is running ({}), started outside this app; it has to finish first", folder.display()));
                }
                let api = self.api();
                self.audit.resume(ctx, &api);
                let folder = self.audit.folder().map(|f| f.display().to_string()).unwrap_or_default();
                self.audit_in_chat(format!("/audit resume ({folder})"));
                return None;
            }
            _ => {}
        }
        if self.audit.running() {
            return Some("An audit is already running; /audit stop stops it".into());
        }
        // One at a time on this machine. One started somewhere else (a terminal, another app) is that one's to show
        // and stop; it is not followed here.
        if arg.trim() == "attach" {
            return Some("An audit is shown by the app or terminal that started it".into());
        }
        if let Some(folder) = crate::audit::running_elsewhere() {
            return Some(format!("Another audit is running ({}), started outside this app; it has to finish first", folder.display()));
        }
        let typed = std::path::PathBuf::from(arg.trim());
        let folder = if !arg.trim().is_empty() && typed.is_dir() { Some(typed) } else { rfd::FileDialog::new().set_title("Folder to audit").pick_folder() };
        let folder = folder?;
        let api = self.api();
        self.audit.start(ctx, &api, folder.clone());
        self.audit_in_chat(format!("/audit {}", folder.display()));
        None
    }

    /// `/proof …` or a message in a proof chat: the request and an answer bla fills, in the proof chat that is open,
    /// else in a chat of its own. Returns a line for the user when there is nothing to do.
    fn proof_in_chat(&mut self, ctx: &egui::Context, request: String) -> Option<String> {
        if self.proof.running() {
            return Some("bla is still working on a proof; Stop ends it".into());
        }
        let session = self.current.and_then(|id| self.chat(id)).and_then(|c| c.bla_session.clone());
        if session.is_none() {
            // A proof gets a chat of its own unless the open one is still empty.
            if self.current.and_then(|id| self.chat(id)).is_none_or(|c| !c.messages.is_empty() || c.ephemeral) {
                self.delete_ephemeral();
                let chat = Conversation::new();
                self.current = Some(chat.id);
                self.chats.insert(0, chat);
            }
        }
        let id = self.current?;
        let api = self.api();
        let author = self.settings.user_name.clone();
        self.proof.start(ctx, &api, &request, session, &author);
        let answer = Message::new(Role::Assistant, self.proof.answer().0);
        let answer_id = answer.id;
        if let Some(chat) = self.chat_mut(id) {
            if chat.messages.is_empty() {
                chat.title = crate::proof::title(&request);
            }
            chat.messages.push(Message::new(Role::User, request));
            chat.messages.push(answer);
            chat.updated = chrono::Utc::now();
        }
        self.proof_answer = Some((id, answer_id, 0));
        self.save_chats();
        None
    }

    /// Writes what bla has said into its answer whenever there is something new, keeps the chat's session, and
    /// saves at the end.
    fn follow_proof(&mut self) {
        let Some((chat, message, seen)) = self.proof_answer else { return };
        let (text, trace, version, ended, session) = self.proof.answer();
        if version == seen {
            return;
        }
        if let Some(c) = self.chat_mut(chat) {
            if session.is_some() {
                c.bla_session = session;
            }
            if let Some(m) = c.messages.iter_mut().find(|m| m.id == message) {
                m.content = text;
                m.reasoning = trace;
            }
            if ended {
                c.updated = chrono::Utc::now();
            }
        }
        self.proof_answer = if ended { None } else { Some((chat, message, version)) };
        if ended {
            self.save_chats();
        }
    }

    /// The request and an answer to fill, in the open chat (a new one when there is none).
    fn audit_in_chat(&mut self, question: String) {
        if self.current.is_none_or(|id| self.chat(id).is_none()) {
            self.new_chat();
        }
        let id = self.current.unwrap();
        let name = self.audit.folder().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let answer = Message::new(Role::Assistant, self.audit.answer().0);
        let answer_id = answer.id;
        if let Some(chat) = self.chat_mut(id) {
            chat.messages.push(Message::new(Role::User, question));
            chat.messages.push(answer);
            if chat.title == "New chat" {
                chat.title = format!("Security audit of {name}");
            }
            chat.updated = chrono::Utc::now();
        }
        self.audit_answer = Some((id, answer_id, 0));
        self.save_chats();
    }

    /// Writes what the audit has done into its answer whenever there is something new, and saves at the end.
    fn follow_audit(&mut self) {
        let Some((chat, message, seen)) = self.audit_answer else { return };
        let (text, trace, version, ended) = self.audit.answer();
        if version == seen {
            return;
        }
        if let Some(m) = self.chat_mut(chat).and_then(|c| c.messages.iter_mut().find(|m| m.id == message)) {
            m.content = text;
            // What each model answered, folded away in the reply's thinking section.
            m.reasoning = trace;
        }
        self.audit_answer = if ended { None } else { Some((chat, message, version)) };
        if ended {
            if let Some(c) = self.chat_mut(chat) {
                c.updated = chrono::Utc::now();
            }
            self.save_chats();
        }
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Reply { chat, message } => self.replace_message(chat, message),
                Event::Done { chat, message } => {
                    if let (Some(model), Some(secs)) = (&message.model, message.first_token_secs) {
                        self.congestion.record(model, secs);
                    }
                    // A spoken question's answer is said, unless it failed or was stopped.
                    if self.talk_reply == Some(message.id) {
                        self.talk_reply = None;
                        if self.talk.is_some() && message.error.is_none() && !message.content.trim().is_empty() {
                            self.say(format!("read-{}", message.id), &message.content);
                        }
                    }
                    self.replace_message(chat, message);
                    self.running.remove(&chat);
                    if let Some(c) = self.chat_mut(chat) {
                        c.updated = chrono::Utc::now();
                    }
                    self.save_chats();
                }
                Event::Approval { chat, ask, reply } => self.approvals.push(PendingApproval { chat, ask, reply: Some(reply) }),
                Event::Title { chat, title } => {
                    if let Some(c) = self.chat_mut(chat) {
                        c.title = title;
                    }
                    self.save_chats();
                }
                Event::Models(Ok(models)) => {
                    self.models = models;
                    self.error = None;
                }
                Event::UserName(name) => {
                    if !self.api().is_blablador() {
                        self.settings.user_name.clear();
                        self.settings.save();
                    } else if let Some(name) = name.filter(|n| *n != self.settings.user_name) {
                        self.settings.user_name = name;
                        self.settings.save();
                    }
                }
                Event::Models(Err(error)) => self.error = Some(format!("Couldn't load the models: {error}")),
                Event::EffortWorked { model, level, index } => {
                    effort::remember(&model, level, index, &mut self.settings.effort_worked);
                    self.settings.save();
                }
                Event::MemoriesChanged => {}
                Event::MemoryLocked { chat } => {
                    if let Some(c) = self.chat_mut(chat) {
                        c.memory_locked = true;
                    }
                    self.save_chats();
                }
                Event::KnowledgeProgress { base, text: Some(text) } => {
                    self.knowledge_progress.insert(base, text);
                }
                Event::KnowledgeProgress { base, text: None } => {
                    self.knowledge_progress.remove(&base);
                }
                Event::KnowledgeAdded { base, document, model } => {
                    if let Some(b) = self.bases.iter_mut().find(|b| b.id == base) {
                        b.documents.push(document);
                        b.embedding_model = model;
                    }
                    knowledge::save_bases(&self.bases);
                }
                Event::PictureRead { name, result } => {
                    let index = self.attachments.iter().position(|a| a.name == name && a.text == PICTURE_PENDING);
                    match (index, result) {
                        (Some(i), Ok(text)) => self.attachments[i].text = format!("[A picture, described by a vision model]\n{text}"),
                        (Some(i), Err(error)) => {
                            self.attachments.remove(i);
                            self.error = Some(error);
                        }
                        (None, _) => {}
                    }
                }
                Event::Error(error) => self.error = Some(error),
                Event::Dictated(result) => {
                    self.transcribing = false;
                    match result {
                        Ok(text) if text.is_empty() => self.notice = Some(("Nothing was heard".into(), std::time::Instant::now())),
                        Ok(text) => {
                            if !self.input.is_empty() && !self.input.ends_with(char::is_whitespace) {
                                self.input.push(' ');
                            }
                            self.input.push_str(&text);
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                Event::Heard(result) => {
                    self.talk_busy = false;
                    match result {
                        Ok(text) => self.heard(text),
                        Err(error) => self.error = Some(error),
                    }
                }
                Event::PlayFile(name) => self.play_file(name),
                Event::Aside(aside) => {
                    if let Some(existing) = self.asides.iter_mut().find(|a| a.id == aside.id) {
                        *existing = aside;
                    }
                }
                Event::AsideDone { aside, context, steps } => {
                    let origin = self.chat(aside.chat).map(|c| c.title.clone()).unwrap_or_else(|| "a chat".into());
                    let model = self.settings.model.clone();
                    if let Some(existing) = self.asides.iter_mut().find(|a| a.id == aside.id) {
                        *existing = aside.clone();
                    }
                    // What was asked aside is kept as a chat of its own, so it can be read again and followed
                    // up; nothing at all came back when there is no text: not worth a chat either.
                    if !aside.answer.trim().is_empty() || aside.is_error {
                        let mut conversation = crate::aside::keep(&aside, &origin, &model, &context, steps);
                        conversation.updated = chrono::Utc::now();
                        if let Some(card) = self.asides.iter_mut().find(|a| a.id == aside.id) {
                            card.answer_chat = Some(conversation.id);
                        }
                        self.chats.insert(0, conversation);
                        self.save_chats();
                    }
                }
            }
        }
    }

    fn replace_message(&mut self, chat: Uuid, message: Message) {
        if let Some(existing) = self.chat_mut(chat).and_then(|c| c.messages.iter_mut().find(|m| m.id == message.id)) {
            *existing = message;
        }
    }

    fn send(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        // A proof chat is answered by bla, which keeps the Lean session.
        if !text.starts_with('/') && self.current.and_then(|id| self.chat(id)).is_some_and(|c| c.bla_session.is_some()) {
            self.input.clear();
            self.proof_pending = Some(text);
            return;
        }
        // Everything in the side panel and the toolbar can be typed as a / command.
        if let Some(command) = crate::commands::parse(&text) {
            self.input.clear();
            self.pending_command = Some(command);
            return;
        }
        // An edit of the last question: it and the answers after it go, and the new text is asked in their place.
        // A picture, a voice or a video it had made is made again from the new text, not answered in words.
        let mut redo: Option<Mode> = None;
        if let Some(edited) = self.editing.take() {
            if let Some(id) = self.current.filter(|id| !self.running.contains_key(id)) {
                let mut gone = Vec::new();
                if let Some(chat) = self.chat_mut(id) {
                    if let Some(at) = chat.messages.iter().position(|m| m.id == edited) {
                        redo = chat.messages.get(at + 1).and_then(|m| m.task.as_deref()).and_then(Mode::of_task);
                        // The picture the question carried stays with the new one.
                        let kept = chat.messages[at].attachments.iter().filter(|a| a.picture.is_some()).cloned().collect::<Vec<_>>();
                        gone = chat.messages[at + 1..].iter().flat_map(|m| m.media().cloned()).collect();
                        chat.messages.truncate(at);
                        for attachment in kept {
                            if !self.attachments.iter().any(|a| a.picture == attachment.picture) {
                                self.attachments.push(attachment);
                            }
                        }
                    }
                }
                for name in gone {
                    media::delete(&name);
                }
            }
        }
        // /btw is answered beside the reply, not in place of it, so it may be asked while one is being
        // written. In a chat that doesn't exist yet there is nothing to ask beside: it starts the chat.
        if let Some(question) = crate::aside::command(&text) {
            if question.is_empty() {
                return;
            }
            if self.current.is_some_and(|id| self.chat(id).is_some()) {
                self.input.clear();
                self.ask_aside(question);
                return;
            }
        }
        if let Some(question) = crate::aside::command(&text) {
            // No chat yet: the question becomes the chat's first one.
            self.input = question;
        }
        let mode_here = self.current.is_some() && self.mode_chat == self.current;
        if self.current.is_none_or(|id| self.chat(id).is_none()) {
            self.new_chat();
        }
        let id = self.current.unwrap();
        if self.running.contains_key(&id) {
            return;
        }
        // The mode chosen before the chat existed belongs to it.
        if mode_here || self.mode_chat.is_none() {
            self.mode_chat = Some(id);
        }
        let mode = redo.unwrap_or(self.mode);
        if mode == Mode::Speech && self.input.trim().is_empty() {
            return;
        }
        if mode == Mode::Text && self.attachments.iter().any(|a| a.text == PICTURE_PENDING) {
            self.error = Some("Still looking at the picture; send again in a moment.".into());
            return;
        }
        let text = self.input.trim().to_string();
        let mut question = Message::new(Role::User, text);
        question.attachments = std::mem::take(&mut self.attachments);
        for attachment in question.attachments.iter_mut().filter(|a| a.text == PICTURE_PENDING) {
            attachment.text = "[A picture]".into();
        }
        self.input.clear();
        let picture = question.picture().cloned();
        let prompt = question.content.clone();
        let chat = self.chat_mut(id).unwrap();
        if chat.title == "New chat" && mode != Mode::Text {
            // No title is asked for a picture: the ask names the chat.
            let title: String = if prompt.is_empty() { format!("{} from a picture", mode.name()) } else { prompt.chars().take(60).collect() };
            chat.title = title;
        }
        chat.messages.push(question);
        chat.updated = chrono::Utc::now();
        match mode {
            Mode::Text => self.start_reply(id),
            mode => self.start_media(id, mode, prompt, picture),
        }
    }

    /// Image, Video or Speech mode: the reply is a picture, a video or Drama 3's voice, made from `prompt` (and the
    /// attached picture: edited, or the video's first frame), kept encrypted with the chat.
    fn start_media(&mut self, id: Uuid, mode: Mode, prompt: String, picture: Option<String>) {
        let mut reply = Message::new(Role::Assistant, "");
        reply.task = mode.task(picture.is_some()).map(String::from);
        reply.request = Some(prompt.clone());
        let (seconds, aspect) = (self.settings.video_seconds, self.settings.video_aspect.clone());
        reply.model = Some(match (mode, picture.is_some()) {
            (Mode::Image, true) => media::IMAGE_EDIT_MODEL,
            (Mode::Image, false) => media::image_model(),
            (Mode::Video, _) => media::VIDEO_MODEL,
            _ => media::SPEECH_MODEL,
        }.to_string());
        reply.status = Some(match (mode, picture.is_some()) {
            (Mode::Image, true) => format!("Editing the picture with {}…", media::IMAGE_EDIT_MODEL),
            (Mode::Image, false) => format!("Creating image with {}…", media::image_model()),
            (Mode::Video, _) => format!("Making a {seconds}-second video with {}… This takes a few minutes.", media::VIDEO_MODEL),
            _ => "Speaking with Drama 3…".into(),
        });
        let reply_id = reply.id;
        if let Some(chat) = self.chat_mut(id) {
            chat.messages.push(reply.clone());
        }
        self.save_chats();
        let api = self.api();
        let events = self.events.clone();
        let handle = self.runtime.spawn(async move {
            let source = picture.as_deref().and_then(media::load);
            let made: anyhow::Result<()> = async {
                match mode {
                    Mode::Image => {
                        let bytes = match &source {
                            Some(original) => media::edit_image(&api, if prompt.is_empty() { "Improve this image" } else { &prompt }, original).await?,
                            None if prompt.is_empty() => anyhow::bail!("Say what to draw."),
                            None => media::generate_image(&api, &prompt).await?,
                        };
                        reply.images.push(media::save(&bytes, media::picture_extension(&bytes)));
                    }
                    Mode::Video => {
                        let ask = if prompt.is_empty() { media::CONTINUE_PROMPT } else { &prompt };
                        let bytes = media::generate_video(&api, ask, seconds, &aspect, source.as_deref()).await?;
                        reply.videos.push(media::save(&bytes, "mp4"));
                    }
                    _ => {
                        let mut sound = Vec::new();
                        // Drama 3 takes so much at once; a long text is said in parts, kept as one file each.
                        for piece in audio::speakable(&prompt) {
                            let bytes = media::speech(&api, &piece, "mp3").await?;
                            sound.push(media::save(&bytes, media::sound_extension(&bytes)));
                        }
                        if sound.is_empty() {
                            anyhow::bail!("There is nothing to say.");
                        }
                        reply.audio = sound;
                    }
                }
                Ok(())
            }
            .await;
            reply.status = None;
            if let Err(error) = made {
                reply.error = Some(format!("{error:#}"));
            }
            let first_sound = reply.audio.first().cloned();
            events.send(Event::Done { chat: id, message: reply });
            if let Some(name) = first_sound {
                events.send(Event::PlayFile(name));
            }
        });
        self.running.insert(id, (reply_id, handle));
    }

    /// Asks a question aside: it goes into a chat of its own, with what was said in this one up to where the
    /// reply that is being written started, so the reply carries on undisturbed.
    fn ask_aside(&mut self, question: String) {
        let Some(chat_id) = self.current.filter(|id| self.chat(*id).is_some()) else { return };
        // One at a time: a second card would push the first out of sight.
        if self.asides.iter().any(|a| a.chat == chat_id && a.answer_chat.is_none()) {
            return;
        }
        let aside = crate::aside::Aside::new(question.clone(), chat_id);
        self.asides.push(aside.clone());
        // The reply that is being written is told about it before its next round, so it doesn't answer the
        // aside itself or wander off.
        if self.running.contains_key(&chat_id) {
            self.aside_questions.lock().unwrap().entry(chat_id).or_default().push(question);
        }

        let Some(chat) = self.chat(chat_id) else { return };
        let model = self.settings.model.clone();
        let busy = self.running.contains_key(&chat_id);
        let mut messages: Vec<Message> = chat.messages.iter().filter(|m| m.error.is_none() || m.role == Role::User).cloned().collect();
        // The reply being written is the last message: only half of it exists, so it is not context for the
        // aside, which is asked beside it.
        if busy && messages.last().is_some_and(|m| m.role == Role::Assistant) {
            messages.pop();
        }
        let context: Vec<serde_json::Value> = messages.iter().map(chat::wire).collect();
        let turn = crate::aside::Turn {
            api: self.api(),
            model,
            aside,
            context,
            web: self.settings.web_search,
        };
        self.runtime.spawn(crate::aside::run(turn, self.events.clone()));
    }

    /// Adds an empty reply to the chat and starts writing it.
    fn start_reply(&mut self, id: Uuid) {
        let model = self.settings.model.clone();
        let mut reply = Message::new(Role::Assistant, "");
        reply.model = Some(model.clone());
        reply.status = Some(crate::chat::potato_verb());
        let Some(chat) = self.chat(id) else { return };
        // A chat asked aside (/btw) carries the chat it came from, so a follow-up has that context.
        let history: Vec<Message> = chat.context.iter().cloned().chain(chat.messages.iter().cloned()).collect();
        let needs_title = chat.title == "New chat";
        let ephemeral = chat.ephemeral;
        let memory_locked = chat.memory_locked;
        let knowledge = self.bases.iter().filter(|b| chat.knowledge.contains(&b.id)).cloned().collect();
        // A disappearing chat can't quote other chats, and is never quoted by them.
        let other_chats = if ephemeral { vec![] } else { self.chats.iter().filter(|c| c.id != id && !c.ephemeral).cloned().collect() };
        let effort = effort::level(&model, &self.settings.efforts);
        let candidates = effort.map(|level| effort::candidates(&model, level, &self.settings.effort_worked)).unwrap_or_default();
        let turn = Turn {
            api: self.api(),
            model,
            effort,
            candidates,
            settings: self.settings.clone(),
            chat: id,
            history,
            other_chats,
            knowledge,
            memory: self.memory.clone(),
            commands_allowed: self.allowed_chats.contains(&id),
            mcp: self.mcp.clone(),
            needs_title,
            ephemeral,
            memory_locked,
            aside_questions: self.aside_questions.clone(),
            spoken: std::mem::take(&mut self.spoken_next),
            reply: reply.clone(),
        };
        let reply_id = reply.id;
        self.chat_mut(id).unwrap().messages.push(reply);
        self.save_chats();
        let handle = self.runtime.spawn(chat::run(turn, self.events.clone()));
        self.running.insert(id, (reply_id, handle));
    }

    fn stop(&mut self, id: Uuid) {
        if self.proof_answer.is_some_and(|(chat, _, _)| chat == id) {
            self.proof.stop();
        }
        let Some((reply_id, handle)) = self.running.remove(&id) else { return };
        handle.abort();
        self.approvals.retain(|a| a.chat != id);
        if let Some(reply) = self.chat_mut(id).and_then(|c| c.messages.iter_mut().find(|m| m.id == reply_id)) {
            reply.status = None;
            for step in reply.steps.iter_mut().filter(|s| s.state == StepState::Running) {
                step.state = StepState::Failed;
            }
            if reply.content.is_empty() {
                reply.error = Some("Stopped.".into());
            }
        }
        self.save_chats();
    }

    /// Deletes every chat, like the apps' "Delete all chats". The desktop app keeps no chat index —
    /// `search_chats` reads the chats themselves — so forgetting them needs nothing more.
    fn delete_all_chats(&mut self) {
        for id in self.running.keys().copied().collect::<Vec<_>>() {
            self.stop(id);
        }
        self.approvals.clear();
        for id in self.chats.iter().map(|c| c.id).collect::<Vec<_>>() {
            self.delete_media_of(id);
        }
        self.chats.clear();
        self.current = None;
        self.save_chats();
        self.new_chat();
    }

    /// "Forget everything": the chats go and so does the memory, so in the end nothing of the user stays on
    /// the device — neither what they said in a chat nor what was learned about them from it. Knowledge bases,
    /// custom instructions, molecular results, room scans, plain copies and the bla sessions of the chats go
    /// too; the API key and settings stay.
    fn forget_everything(&mut self) {
        let sessions: Vec<String> = self.chats.iter().filter_map(|c| c.bla_session.clone()).collect();
        self.delete_all_chats();
        self.memory.lock().unwrap().delete_all();
        self.settings.instructions.clear();
        self.settings.save();
        crate::knowledge::delete_all();
        self.bases.clear();
        self.proteins.forget_all();
        let _ = std::fs::remove_dir_all(storage::path("rooms"));
        let _ = std::fs::remove_dir_all(crate::proof::work_dir());
        media::clear_decrypted();
        let sessions_dir = crate::audit::bla_home().join("sessions");
        for id in sessions {
            if id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                let _ = std::fs::remove_file(sessions_dir.join(format!("{id}.jsonl")));
                let _ = std::fs::remove_file(sessions_dir.join(format!("{id}.name")));
            }
        }
    }

    fn regenerate(&mut self) {
        let Some(id) = self.current else { return };
        if self.running.contains_key(&id) {
            return;
        }
        let Some(chat) = self.chat_mut(id) else { return };
        let mut redo = None;
        if chat.messages.last().is_some_and(|m| m.role == Role::Assistant) {
            let last = chat.messages.pop().unwrap();
            redo = last.task.as_deref().and_then(Mode::of_task).map(|mode| (mode, last.request.clone()));
            for name in last.media() {
                media::delete(name);
            }
        }
        let Some(question) = chat.messages.last().filter(|m| m.role == Role::User).cloned() else { return };
        // A picture, a voice or a video is made again the same way; only a reply in words is answered again.
        match redo {
            Some((mode, request)) => self.start_media(id, mode, request.unwrap_or(question.content.clone()), question.picture().cloned()),
            None => self.start_reply(id),
        }
    }

    // MARK: sound

    /// Says a reply with Drama 3, a few sentences at a time, the first heard while the rest is still being made.
    fn say(&mut self, key: String, text: &str) {
        self.stop_playing();
        let pieces = audio::speakable(text);
        if pieces.is_empty() {
            return;
        }
        if self.talk.is_some() {
            self.talk_said = pieces.iter().flat_map(|p| audio::words(p)).collect();
            if let Some(talk) = &self.talk {
                talk.speaking(true);
            }
        }
        let (player, feed) = audio::Player::start();
        self.player = Some((key, player));
        let api = self.api();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            for piece in pieces {
                let sound = match media::speech(&api, &piece, "wav").await {
                    Ok(bytes) => audio::decode(&bytes),
                    Err(error) => Err(format!("Drama 3: {error:#}")),
                };
                match sound {
                    Ok(sound) => {
                        // The player is gone: stopped.
                        if feed.send(sound).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        events.send(Event::Error(error));
                        return;
                    }
                }
            }
        });
    }

    /// Plays a saved sound file (a Speech reply).
    fn play_file(&mut self, name: String) {
        self.stop_playing();
        let Some(bytes) = media::load(&name) else {
            self.error = Some("The sound file is gone.".into());
            return;
        };
        let (player, feed) = audio::Player::start();
        self.player = Some((name, player));
        let events = self.events.clone();
        self.runtime.spawn_blocking(move || match audio::decode(&bytes) {
            Ok(sound) => {
                let _ = feed.send(sound);
            }
            Err(error) => events.send(Event::Error(error)),
        });
    }

    fn stop_playing(&mut self) {
        if let Some((_, player)) = self.player.take() {
            player.stop();
            if let Some(talk) = &self.talk {
                talk.speaking(false);
            }
        }
    }

    /// The microphone button: starts dictating, or stops and writes down what was said.
    fn dictate(&mut self) {
        match self.recorder.take() {
            None => match audio::Recorder::start() {
                Ok(recorder) => {
                    self.stop_playing();
                    self.recorder = Some(recorder);
                }
                Err(error) => self.error = Some(error),
            },
            Some(recorder) => {
                let samples = recorder.finish();
                if (samples.len() as u32) < audio::WHISPER_RATE / 4 {
                    return;
                }
                self.transcribing = true;
                let wav = audio::wav16(&samples, audio::WHISPER_RATE);
                let api = self.api();
                let language = self.settings.speech_language.clone();
                let events = self.events.clone();
                self.runtime.spawn(async move {
                    let text = media::transcribe(&api, &wav, Some(&language)).await.map_err(|e| format!("Whisper: {e:#}"));
                    events.send(Event::Dictated(text));
                });
            }
        }
    }

    /// Talking with Blablador: the microphone stays open, each pause sends what was said, and the answer is said.
    fn set_talk(&mut self, on: bool) {
        if !on {
            self.talk = None;
            self.talk_reply = None;
            self.stop_playing();
            return;
        }
        if self.talk.is_some() {
            return;
        }
        self.recorder = None;
        let context = self.events.context.clone();
        match audio::Talk::start(move || context.request_repaint()) {
            Ok(talk) => self.talk = Some(talk),
            Err(error) => self.error = Some(error),
        }
    }

    /// A turn heard while talking: our own voice coming back is dropped, talking while Blablador speaks stops it,
    /// and anything else is asked in the open chat.
    fn heard(&mut self, text: String) {
        if self.talk.is_none() || text.trim().is_empty() {
            return;
        }
        let words = audio::words(&text);
        if audio::is_echo(&words, &self.talk_said) {
            return;
        }
        if self.current.is_some_and(|id| self.running.contains_key(&id)) {
            return;
        }
        // While the answer is read aloud, only a person cutting in stops it, not the loudspeaker misheard.
        if self.player.is_some() && !audio::is_barge_in(&words, &self.talk_said) {
            return;
        }
        self.stop_playing();
        self.mode = Mode::Text;
        self.input = text;
        self.spoken_next = true;
        self.send();
        self.spoken_next = false;
        self.talk_reply = self.current.and_then(|id| self.running.get(&id)).map(|(reply, _)| *reply);
    }

    /// Every frame: a player that finished goes, and turns heard while talking go to Whisper.
    fn follow_sound(&mut self, ctx: &egui::Context) {
        if let Some((_, player)) = &self.player {
            if player.finished() {
                if let Some(trouble) = player.take_trouble() {
                    self.error = Some(trouble);
                }
                self.player = None;
                if let Some(talk) = &self.talk {
                    talk.speaking(false);
                }
            }
        }
        if let Some(talk) = &self.talk {
            while let Ok(turn) = talk.turns.try_recv() {
                if self.talk_busy {
                    continue;
                }
                self.talk_busy = true;
                let wav = audio::wav16(&turn, audio::WHISPER_RATE);
                let api = self.api();
                let language = self.settings.speech_language.clone();
                let events = self.events.clone();
                self.runtime.spawn(async move {
                    let text = media::transcribe(&api, &wav, Some(&language)).await.map_err(|e| format!("Whisper: {e:#}"));
                    events.send(Event::Heard(text));
                });
            }
        }
        if self.player.is_some() || self.recorder.is_some() || self.talk.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn attach(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            if let Ok(bytes) = std::fs::read(&path) {
                if extract::is_picture(&bytes) {
                    self.attach_picture(name, bytes);
                    continue;
                }
            }
            match extract::text_of(&path) {
                Ok(text) => self.attachments.push(Attachment {
                    name: path.file_name().unwrap_or_default().to_string_lossy().into(),
                    text: text.chars().take(extract::MAX_ATTACHMENT).collect(),
                    picture: None,
                }),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }

    /// ⌘V: attach what was copied, if it was a picture or files, and say so. `false` means it was text after all,
    /// which egui pastes itself.
    fn paste_attachment(&mut self) -> bool {
        let existing: Vec<String> = self.attachments.iter().map(|a| a.name.clone()).collect();
        match clipboard::attachment() {
            Ok(Some(clipboard::Contents::Files(paths))) => {
                self.attach(paths);
                true
            }
            Ok(Some(clipboard::Contents::Picture(bytes))) => {
                // Named here rather than in `clipboard`, which knows nothing of the composer's attachments.
                let name = clipboard::picture_name(&existing);
                self.attach_picture(name, bytes);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.error = Some(error);
                // Taken as ours anyway: the clipboard held a picture the app couldn't read, and pasting whatever text
                // came with it would answer a question the user didn't ask.
                true
            }
        }
    }

    /// A picture becomes text the chat model can read: a vision model describes it and copies out any text in it.
    /// The chat's own model is asked first, then Blablador's default, which can see.
    /// The bytes are a picture file: what a file holds, or a pasted or dropped picture as `clipboard` encodes it.
    fn attach_picture(&mut self, name: String, bytes: Vec<u8>) {
        // The picture itself is kept too (encrypted, like everything): Image mode edits it, Video mode starts from it.
        let kept = media::save(&bytes, media::picture_extension(&bytes));
        self.attachments.push(Attachment { name: name.clone(), text: PICTURE_PENDING.into(), picture: Some(kept) });
        let api = self.api();
        let events = self.events.clone();
        let model = self.settings.model.clone();
        self.runtime.spawn(async move {
            let result = async {
                let picture = extract::picture_data_url(&bytes).map_err(|e| e.to_string())?;
                let prompt = "Describe this picture in detail for someone who can't see it: what and who is in it, the setting, \
                    and anything notable. Copy out every piece of text in it exactly, in its language.";
                let first = api.look_at(&model, prompt, &picture).await;
                let answer = match first {
                    Err(_) if model != blablador_models::DEFAULT_MODEL => api.look_at(blablador_models::DEFAULT_MODEL, prompt, &picture).await,
                    other => other,
                };
                answer.map_err(|e| format!("Couldn't read the picture: {e:#}"))
            }
            .await;
            events.send(Event::PictureRead { name, result });
        });
    }

    fn add_to_knowledge(&mut self, base: KnowledgeBase, files: Vec<PathBuf>) {
        let api = self.api();
        let events = self.events.clone();
        self.runtime.spawn(async move {
            let mut base = base;
            for (number, file) in files.iter().enumerate() {
                let name = file.file_name().unwrap_or_default().to_string_lossy().to_string();
                let label = if files.len() > 1 { format!("{name} · {}/{}", number + 1, files.len()) } else { name.clone() };
                let progress = |percent: u32| events.send(Event::KnowledgeProgress { base: base.id, text: Some(format!("Indexing {label} · {percent}%")) });
                match knowledge::index(&api, &base, file, progress).await {
                    Ok((document, model)) => {
                        base.embedding_model = model.clone();
                        events.send(Event::KnowledgeAdded { base: base.id, document, model });
                    }
                    Err(error) => events.send(Event::Error(format!("{name}: {error:#}"))),
                }
            }
            events.send(Event::KnowledgeProgress { base: base.id, text: None });
        });
    }

    // MARK: drawing

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("New chat")).clicked() {
            self.new_chat();
        }
        // Beside New chat, where a chat is started. Its title is the line's label while it lasts, and the row
        // stays lit while that chat is open, since it is not in the list below to show it.
        if ui
            .add_sized([ui.available_width(), 24.0], egui::Button::new("👁 Disappearing chat").selected(self.is_disappearing()))
            .clicked()
        {
            self.new_disappearing_chat();
        }
        ui.add_space(6.0);
        let bottom = 6.0 * 26.0 + 12.0;
        egui::ScrollArea::vertical().max_height(ui.available_height() - bottom).auto_shrink([false, false]).show(ui, |ui| {
            let mut delete = None;
            let mut pick = None;
            // A disappearing chat stays out of the list while it lasts.
            for chat in self.chats.iter().filter(|c| !c.ephemeral) {
                let busy = self.running.contains_key(&chat.id);
                let title = if busy { format!("● {}", chat.title) } else { chat.title.clone() };
                let response = ui.add_sized([ui.available_width(), 22.0], egui::Button::selectable(self.current == Some(chat.id), title));
                if response.clicked() {
                    pick = Some(chat.id);
                }
                response.context_menu(|ui| {
                    if ui.button("Rename…").clicked() {
                        self.renaming = Some((chat.id, chat.title.clone()));
                        ui.close();
                    }
                    if ui.button("Delete").clicked() {
                        delete = Some(chat.id);
                        ui.close();
                    }
                });
            }
            // Picking a chat from the list leaves the disappearing one behind for good.
            if let Some(id) = pick {
                self.delete_ephemeral();
                self.current = Some(id);
            }
            if let Some(id) = delete {
                self.stop(id);
                self.delete_media_of(id);
                self.chats.retain(|c| c.id != id);
                // Its aside cards go with it.
                self.asides.retain(|a| a.chat != id);
                self.aside_questions.lock().unwrap().remove(&id);
                if self.current == Some(id) {
                    self.current = self.chats.first().map(|c| c.id);
                }
                self.save_chats();
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(6.0);
            for (label, flag) in [("Settings", &mut self.show_settings), ("Memory", &mut self.show_memory), ("Knowledge", &mut self.show_knowledge), ("Connected tools", &mut self.mcp_window.open), ("3D room", &mut self.mapper.open), ("Proteins…", &mut self.proteins.open)] {
                if ui.add_sized([ui.available_width(), 24.0], egui::Button::new(label).selected(*flag)).clicked() {
                    *flag = !*flag;
                }
            }
            // Puts /proof in the message box: the statement goes after it.
            let label = if self.proof.running() { "Proof (running)" } else { "Prove a theorem…" };
            if ui.add_sized([ui.available_width(), 24.0], egui::Button::new(label).selected(self.proof.running())).clicked() {
                self.input = "/proof ".into();
            }
            // The same as typing /audit: asks for the folder, and the audit is answered in the chat.
            let label = if self.audit.running() { "Security audit (running)" } else { "Security audit…" };
            if ui.add_sized([ui.available_width(), 24.0], egui::Button::new(label).selected(self.audit.running())).clicked() {
                self.pending_command = Some(crate::commands::Command::Audit(String::new()));
            }
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let mut model = self.settings.model.clone();
            egui::ComboBox::from_id_salt("model").width(280.0).selected_text(&model).show_ui(ui, |ui| {
                let current = self.settings.model.clone();
                if !self.models.contains(&current) {
                    ui.selectable_value(&mut model, current.clone(), &current);
                }
                for id in &self.models {
                    ui.selectable_value(&mut model, id.clone(), id);
                }
            });
            if let Some((level, text)) = self.congestion.status(&self.settings.model) {
                let color = match level {
                    crate::timing::Level::Green => Color32::from_rgb(60, 170, 80),
                    crate::timing::Level::Amber => Color32::from_rgb(230, 160, 30),
                    crate::timing::Level::Red => Color32::from_rgb(210, 60, 50),
                };
                ui.label(RichText::new("●").color(color)).on_hover_text(text);
            }
            if ui.button("⟳").on_hover_text("Reload the models").clicked() {
                self.load_models();
            }
            if model != self.settings.model {
                self.settings.model = model;
                self.settings.save();
            }

            let levels = effort::levels(&self.settings.model);
            if let Some(mut level) = effort::level(&self.settings.model, &self.settings.efforts) {
                let before = level;
                egui::ComboBox::from_id_salt("effort").selected_text(format!("Thinking: {}", level.name())).show_ui(ui, |ui| {
                    for option in levels {
                        ui.selectable_value(&mut level, option, option.name());
                    }
                });
                if level != before {
                    self.settings.efforts.insert(self.settings.model.clone(), level.raw().into());
                    self.settings.save();
                }
            }

            ui.separator();
            let mut changed = ui.toggle_value(&mut self.settings.web_search, "Web").on_hover_text("Search the web and read pages").changed();
            changed |= ui.toggle_value(&mut self.settings.memory, "Memory").on_hover_text("Remember facts about you across chats").changed();
            // Agent mode in one click: choose a folder and let the agent work in it, or stop.
            let agent_on = self.settings.workspace.is_some() && self.settings.commands;
            let label = match (agent_on, self.settings.workspace.as_deref()) {
                (true, Some(folder)) => format!("Agent · {}", std::path::Path::new(folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.to_string())),
                _ => "Agent mode".to_string(),
            };
            let agent = ui.add(egui::Button::new(label).selected(agent_on)).on_hover_text(if agent_on {
                "Stop working in this folder"
            } else {
                "Agent mode: choose a folder the agent can read, edit and run commands in, after you approve each one"
            });
            if agent.clicked() {
                if agent_on {
                    self.settings.workspace = None;
                    self.settings.commands = false;
                    changed = true;
                } else if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    self.settings.workspace = Some(folder.display().to_string());
                    self.settings.commands = true;
                    changed = true;
                }
            }
            if changed {
                self.settings.save();
            }

            if let Some(id) = self.current {
                let selected = self.chat(id).map(|c| c.knowledge.len()).unwrap_or(0);
                let label = if selected > 0 { format!("Knowledge ({selected})") } else { "Knowledge".into() };
                ui.menu_button(label, |ui| {
                    if self.bases.is_empty() {
                        ui.label("No knowledge bases yet.");
                    }
                    let bases: Vec<(Uuid, String)> = self.bases.iter().map(|b| (b.id, b.name.clone())).collect();
                    let mut changed = false;
                    if let Some(chat) = self.chats.iter_mut().find(|c| c.id == id) {
                        for (base, name) in bases {
                            let mut on = chat.knowledge.contains(&base);
                            if ui.checkbox(&mut on, name).changed() {
                                chat.knowledge.retain(|b| *b != base);
                                if on {
                                    chat.knowledge.push(base);
                                }
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        self.save_chats();
                    }
                    ui.separator();
                    if ui.button("Manage…").clicked() {
                        self.show_knowledge = true;
                        ui.close();
                    }
                });
            }
        });
    }

    fn messages(&mut self, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(chat) = self.current.and_then(|id| self.chats.iter().find(|c| c.id == id)) else {
            welcome(ui, &self.ideas, self.all_ideas, &self.greeting_line(), &mut actions);
            return actions;
        };
        if chat.messages.is_empty() {
            welcome(ui, &self.ideas, self.all_ideas, &self.greeting_line(), &mut actions);
            return actions;
        }
        let busy = self.running.contains_key(&chat.id);
        let playing = self.player.as_ref().map(|(key, _)| key.clone());
        let last = chat.messages.len() - 1;
        let width = ui.available_width().min(860.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    for (index, message) in chat.messages.iter().enumerate() {
                        ui.add_space(10.0);
                        match message.role {
                            Role::User => {
                                user_message(ui, message);
                                // An attached picture, small, under the question it was sent with.
                                if let Some(name) = message.picture() {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                        if let Some(texture) = texture(ui.ctx(), &mut self.textures, name) {
                                            ui.add(egui::Image::new(&texture).max_size(egui::vec2(160.0, 160.0)).corner_radius(6.0));
                                        }
                                    });
                                }
                            }
                            Role::Assistant => {
                                assistant_message(ui, message, &mut self.markdown);
                                media_of(ui, message, &mut self.textures, playing.as_deref(), &mut actions);
                                ui.horizontal(|ui| {
                                    if !message.content.is_empty() && ui.small_button("Copy").clicked() {
                                        actions.push(Action::Copy(message.content.clone()));
                                    }
                                    if !message.content.trim().is_empty() && message.status.is_none() {
                                        let key = format!("read-{}", message.id);
                                        if playing.as_deref() == Some(key.as_str()) {
                                            if ui.small_button("■ Stop").clicked() {
                                                actions.push(Action::StopPlaying);
                                            }
                                        } else if ui.small_button("🔊 Read aloud").on_hover_text("Drama 3 reads the answer").clicked() {
                                            actions.push(Action::ReadAloud(message.id, message.content.clone()));
                                        }
                                    }
                                    let again = match message.task.as_deref() {
                                        Some(media::TASK_IMAGE) => "Draw it again",
                                        Some(media::TASK_EDIT_IMAGE) => "Edit it again",
                                        Some(media::TASK_SPEECH) => "Say it again",
                                        Some(media::TASK_VIDEO) => "Make it again",
                                        _ => "Regenerate",
                                    };
                                    if index == last && !busy && ui.small_button(again).clicked() {
                                        actions.push(Action::Regenerate);
                                    }
                                    let tokens = message.tokens.map(|(prompt, completion)| prompt + completion);
                                    let timing = crate::timing::line(message.total_secs, message.first_token_secs, message.tokens_per_sec, tokens);
                                    if !timing.is_empty() {
                                        let label = ui.weak(timing);
                                        if let Some((prompt, completion)) = message.tokens {
                                            label.on_hover_text(format!("{} in + {} out", crate::timing::thousands(prompt), crate::timing::thousands(completion)));
                                        }
                                    }
                                });
                            }
                        }
                    }
                    ui.add_space(12.0);
                });
            });
        });
        actions
    }

    /// The aside cards of the open chat: a /btw question and its answer, while the reply keeps being written.
    fn asides(&mut self, ui: &mut egui::Ui) {
        let Some(chat_id) = self.current else { return };
        let cards: Vec<crate::aside::Aside> = self.asides.iter().filter(|a| a.chat == chat_id).cloned().collect();
        let mut close = None;
        let mut open = None;
        for aside in cards {
            ui.add_space(4.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Aside");
                    ui.weak(&aside.question);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✕").on_hover_text("Dismiss").clicked() {
                            close = Some(aside.id);
                        }
                        if aside.answer_chat.is_some() && ui.small_button("Open chat").clicked() {
                            open = Some(aside.id);
                        }
                    });
                });
                if aside.shown().is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak(aside.status.clone().unwrap_or_else(|| "Thinking…".into()));
                    });
                } else {
                    ui.add(egui::Label::new(aside.shown()).wrap().selectable(true));
                    if aside.is_error {
                        ui.colored_label(Color32::from_rgb(220, 80, 70), "The answer failed.");
                    }
                    if let Some(status) = &aside.status {
                        ui.weak(status);
                    }
                }
            });
        }
        if let Some(id) = close {
            // Closing a card that is still being answered stops it; a finished one is only hidden.
            self.asides.retain(|a| a.id != id);
        }
        if let Some(id) = open {
            if let Some(chat) = self.asides.iter().find(|a| a.id == id).and_then(|a| a.answer_chat) {
                self.delete_ephemeral();
                self.current = Some(chat);
                self.asides.retain(|a| a.id != id);
            }
        }
    }

    fn composer(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        self.asides(ui);
        if self.is_disappearing() {
            let mut end = false;
            egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8.0).inner_margin(8.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("👁");
                    ui.vertical(|ui| {
                        ui.strong("This chat disappears");
                        ui.weak("Nothing is saved, and nothing of it is remembered or heard in other chats.");
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("✕").on_hover_text("End the disappearing chat").clicked() {
                            end = true;
                        }
                    });
                });
            });
            ui.add_space(4.0);
            if end {
                self.new_chat();
            }
        }
        if self.is_memory_locked() {
            let mut unlock = false;
            egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8.0).inner_margin(8.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("🔒");
                    ui.vertical(|ui| {
                        ui.strong("Memory is locked in this chat");
                        ui.weak("It read web pages, files or command output, so nothing is saved to or forgotten from memory here.");
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Unlock").on_hover_text("Allow memory changes in this chat again").clicked() {
                            unlock = true;
                        }
                    });
                });
            });
            ui.add_space(4.0);
            if unlock {
                self.unlock_memory();
            }
        }
        if !self.attachments.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let mut remove = None;
                for (index, file) in self.attachments.iter().enumerate() {
                    let label = if file.text == PICTURE_PENDING && self.mode == Mode::Text {
                        format!("🖼 {} · reading…  ✕", file.name)
                    } else if file.picture.is_some() {
                        format!("🖼 {}  ✕", file.name)
                    } else {
                        format!("📄 {}  ✕", file.name)
                    };
                    if ui.button(label).on_hover_text("Remove").clicked() {
                        remove = Some(index);
                    }
                }
                if let Some(index) = remove {
                    let removed = self.attachments.remove(index);
                    // Not in any message yet, so nothing else names it.
                    if let Some(name) = removed.picture {
                        let in_chat = self.chats.iter().any(|c| c.messages.iter().any(|m| m.media().any(|n| *n == name)));
                        if !in_chat {
                            media::delete(&name);
                        }
                    }
                }
            });
        }
        let busy = self.current.is_some_and(|id| self.running.contains_key(&id) || self.proof_answer.is_some_and(|(chat, _, _)| chat == id));
        let editor_id = egui::Id::unique("composer");
        // Enter sends, Shift+Enter starts a new line.
        // The box takes Enter and Up when it has the keyboard, or when nothing has (the window is focused but no
        // field is: the composer takes the focus back later in the frame, after the keys were read, and Enter then
        // reached the field as a line break instead of sending).
        let window_focused = ui.input(|i| i.viewport().focused.unwrap_or(false));
        let focused = ui.memory(|m| m.has_focus(editor_id) || (window_focused && m.focused().is_none()))
            && self.approvals.is_empty()
            && !self.show_settings;
        // Plain Enter never makes a line in the box (its return key is Shift+Enter, below): it sends, or does nothing
        // while a reply is being written. Cmd/Ctrl+Enter makes a line too, as in the other apps.
        // consume_key ignores Shift unless it is asked for, so Shift+Enter is ruled out first: it makes the line.
        let enter = focused && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(egui::Modifiers::NONE, Key::Enter)) && !busy;
        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Enter)) {
            let state = egui::TextEdit::load_state(ui.ctx(), editor_id);
            let range = state.as_ref().and_then(|s| s.cursor.char_range());
            let (_, caret) = insert_typed(&mut self.input, range.map(|r| (r.primary.index.0, r.secondary.index.0)), "\n");
            let mut state = state.unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
            state.store(ui.ctx(), editor_id);
        }
        // Up in an empty box edits the last question, as in a terminal; Esc lets it go.
        if focused && !busy && self.input.is_empty() && self.attachments.is_empty() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            if let Some(last) = self.current.and_then(|id| self.chat(id)).and_then(|c| c.messages.iter().rev().find(|m| m.role == Role::User)).map(|m| (m.id, m.content.clone())) {
                self.input = last.1;
                self.editing = Some(last.0);
                // The caret goes to the end, where the user would go on typing.
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), editor_id) {
                    let end = egui::text::CCursor::new(self.input.chars().count());
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    state.store(ui.ctx(), editor_id);
                }
            }
        }
        if self.editing.is_some() && (self.input.is_empty() || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))) {
            if !self.input.is_empty() {
                self.input.clear();
            }
            self.editing = None;
        }
        if self.editing.is_some() {
            ui.weak("Editing your last message: sending replaces it and its answer · Esc to cancel");
        }
        // The / commands that match what is typed; clicking one puts it in the box.
        let suggestions = crate::commands::suggestions(&self.input);
        if !suggestions.is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                for (name, text) in suggestions {
                    let label = egui::RichText::new(format!("/{name}")).strong();
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(label).frame(false)).clicked() {
                            self.input = format!("/{name} ");
                            ui.memory_mut(|m| m.request_focus(editor_id));
                        }
                        ui.weak(text);
                    });
                }
            });
        }
        // Typing while no text field has the keyboard goes into the composer: on Windows the window can be focused
        // with nothing inside it focused, and then every key fell on the floor.
        let stray = !ui.ctx().egui_wants_keyboard_input()
            && !self.show_settings
            && self.approvals.is_empty()
            && ui.input(|i| i.viewport().focused.unwrap_or(false));
        if stray {
            // Taken out of the events, or the composer, focused below, would read them again this frame.
            let typed: String = ui.input_mut(|i| {
                let typed = i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
                typed
            });
            if !typed.is_empty() {
                // Where the caret was, not the end: Windows drops the focus by itself now and then, and typing in
                // the middle of a sentence then jumped to the end with the letter added there.
                let state = egui::TextEdit::load_state(ui.ctx(), editor_id);
                let range = state.as_ref().and_then(|s| s.cursor.char_range());
                let (_, caret) = insert_typed(&mut self.input, range.map(|r| (r.primary.index.0, r.secondary.index.0)), &typed);
                ui.memory_mut(|m| m.request_focus(editor_id));
                let mut state = state.unwrap_or_default();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(caret))));
                state.store(ui.ctx(), editor_id);
            }
        }
        self.mode_bar(ui);
        ui.horizontal(|ui| {
            let button_width = 70.0;
            // Focus the composer whenever nothing else has focus and the window itself is focused, and before it
            // reads this frame's keys: taking focus every frame stole it from other fields, focusing before Windows
            // gives the window focus left text input (IME) off, and on Windows the focus also goes away by itself,
            // so taking it back only while the box was empty lost every key after the first letter.
            let window_focused = ui.input(|i| i.viewport().focused.unwrap_or(false));
            let nothing_focused = ui.memory(|m| m.focused().is_none());
            if window_focused && nothing_focused && self.approvals.is_empty() && !self.show_settings {
                ui.memory_mut(|m| m.request_focus(editor_id));
            }
            // The box grows with what is in it up to COMPOSER_MAX_ROWS lines and scrolls inside itself after
            // that, keeping the caret in view, as the composer does on iOS and Android.
            let row = ui.text_style_height(&egui::TextStyle::Body);
            let gap = ui.spacing().item_spacing.x;
            let text_width = (ui.available_width() - 2.0 * button_width - 2.0 * gap).max(80.0);
            let lines = wrapped_lines(ui, &self.input, text_width - TEXT_MARGIN * 2.0 - SCROLLBAR);
            let height = lines.min(COMPOSER_MAX_ROWS) as f32 * row + 2.0 * TEXT_MARGIN;
            ui.allocate_ui_with_layout(egui::vec2(button_width, height), egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if ui.button("Attach").on_hover_text("Add PDFs, text files or pictures").clicked() {
                    if let Some(paths) = rfd::FileDialog::new().pick_files() {
                        self.attach(paths);
                    }
                }
            });
            ui.allocate_ui_with_layout(egui::vec2(text_width, height), egui::Layout::top_down(egui::Align::Min), |ui| {
                egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(egui::TextEdit::multiline(&mut self.input)
                            .id(editor_id)
                            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, Key::Enter))
                            .hint_text(self.mode.hint())
                            .desired_rows(lines.min(COMPOSER_MAX_ROWS))
                            .desired_width(f32::INFINITY));
                    });
            });
            ui.allocate_ui_with_layout(egui::vec2(button_width, height), egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if busy {
                    if ui.add_sized([button_width, 32.0], egui::Button::new("Stop")).clicked() {
                        if let Some(id) = self.current {
                            self.stop(id);
                        }
                    }
                } else if ui.add_sized([button_width, 32.0], egui::Button::new("Send")).clicked() || enter {
                    self.send();
                }
            });
        });
        ui.add_space(6.0);
    }

    /// The reply modes, the microphone and talking, above the message box.
    fn mode_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for mode in Mode::ALL {
                let tip = match mode {
                    Mode::Text => "Answers in words",
                    Mode::Image => "Draws what you ask with FLUX.2, or edits an attached picture",
                    Mode::Video => "Makes a video with sound; an attached picture is its first frame",
                    Mode::Speech => "Drama 3 says your text out loud",
                };
                if ui.selectable_label(self.mode == mode, mode.name()).on_hover_text(tip).clicked() {
                    self.mode = mode;
                    self.mode_chat = self.current;
                }
            }
            if self.mode == Mode::Video {
                let seconds = self.settings.video_seconds;
                let mut changed = false;
                egui::ComboBox::from_id_salt("video-seconds").selected_text(format!("{seconds} s")).width(60.0).show_ui(ui, |ui| {
                    for option in media::VIDEO_SECONDS {
                        changed |= ui.selectable_value(&mut self.settings.video_seconds, option, format!("{option} seconds")).changed();
                    }
                });
                let shape = media::VIDEO_ASPECTS.iter().find(|(id, _)| *id == self.settings.video_aspect).map(|(_, n)| *n).unwrap_or("Landscape");
                egui::ComboBox::from_id_salt("video-aspect").selected_text(shape).show_ui(ui, |ui| {
                    for (id, name) in media::VIDEO_ASPECTS {
                        changed |= ui.selectable_value(&mut self.settings.video_aspect, id.to_string(), name).changed();
                    }
                });
                if changed {
                    self.settings.save();
                }
            }
            ui.separator();
            let label = if self.recorder.is_some() {
                let (level, seconds) = self.recorder.as_ref().map(|r| (r.level(), r.started.elapsed().as_secs())).unwrap_or_default();
                let bars = "▮".repeat(1 + (level * 4.0) as usize);
                format!("■ Stop dictating · {seconds} s {bars}")
            } else if self.transcribing {
                "Writing it down…".into()
            } else {
                "🎤 Dictate".into()
            };
            let enabled = !self.transcribing && self.talk.is_none();
            if ui.add_enabled(enabled, egui::Button::new(label).selected(self.recorder.is_some())).on_hover_text("Speak, then click again: Whisper writes it into the box").clicked() {
                self.dictate();
            }
            let talking = self.talk.is_some();
            if ui.add(egui::Button::new("🗣 Talk").selected(talking)).on_hover_text("Talk with Blablador: it listens, and answers out loud (/talk)").clicked() {
                self.set_talk(!talking);
            }
            if let Some(talk) = &self.talk {
                let state = if self.player.is_some() {
                    "speaking".to_string()
                } else if self.talk_busy {
                    "writing it down…".into()
                } else if self.talk_reply.is_some() {
                    "thinking…".into()
                } else if talk.hearing() {
                    format!("hearing you {}", "▮".repeat(1 + (talk.level() * 4.0) as usize))
                } else {
                    "listening".into()
                };
                ui.weak(state);
            }
            if self.player.is_some() && ui.small_button("■ Stop").on_hover_text("Stop speaking").clicked() {
                self.stop_playing();
            }
        });
    }

    /// "Get a Blablador API key": on the Blablador endpoint the hand-off (approve in the browser, the key arrives by
    /// itself); elsewhere, or when the token generator can't do it, the prefilled form whose key is pasted.
    fn key_request_ui(&mut self, ui: &mut egui::Ui) {
        use crate::handoff::State;
        let hint = "Sign in with your institution (JSC Login), check the prefilled form, press Create Token and paste the key here.";
        if self.settings.endpoint.trim_end_matches('/') != crate::api::DEFAULT_ENDPOINT {
            ui.hyperlink_to("Get a Blablador API key", crate::api::new_key_url()).on_hover_text(hint);
            return;
        }
        let mut start = false;
        let mut cancel = false;
        ui.vertical(|ui| match self.key_request.as_ref().map(|r| r.state.clone()) {
            None => start = ui.link("Get a Blablador API key").on_hover_text("Opens your browser: approve the request there and the key is saved here by itself.").clicked(),
            Some(State::Starting) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Asking the token generator…");
                });
            }
            Some(State::Waiting { code, url }) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Approve the request in your browser. Code:");
                    ui.strong(egui::RichText::new(code).monospace().size(16.0));
                });
                ui.horizontal(|ui| {
                    ui.hyperlink_to("Open the page again", url);
                    cancel = ui.button("Cancel").clicked();
                });
            }
            Some(State::Ended(message)) => {
                ui.label(message);
                ui.horizontal(|ui| {
                    start = ui.button("Try again").clicked();
                    cancel = ui.button("Close").clicked();
                });
            }
        });
        if cancel {
            if let Some(r) = self.key_request.take() {
                r.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.key_events = None;
        }
        if start {
            self.start_key_request();
        }
    }

    fn start_key_request(&mut self) {
        if let Some(r) = self.key_request.take() {
            r.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.key_request = Some(crate::handoff::KeyRequest { state: crate::handoff::State::Starting, stop: stop.clone() });
        let (tx, rx) = std::sync::mpsc::channel();
        self.key_events = Some(rx);
        let ctx = self.events.context.clone();
        self.runtime.spawn(async move {
            let base = blablador_models::token_generator();
            let base = base.as_str();
            let started = crate::handoff::start(base, &crate::handoff::key_name()).await;
            let _ = tx.send(crate::handoff::Event::Started(started.clone()));
            ctx.request_repaint();
            if let Some(started) = started {
                if let Some(answer) = crate::handoff::wait(base, &started, &stop, std::time::Duration::from_secs(1)).await {
                    let _ = tx.send(crate::handoff::Event::Settled(answer));
                    ctx.request_repaint();
                }
            }
        });
    }

    /// What the hand-off's task said since the last frame.
    fn key_request_events(&mut self, ctx: &egui::Context) {
        use crate::handoff::{Event, State};
        use blablador_models::handoff::Poll;
        let Some(rx) = &self.key_events else { return };
        let events: Vec<Event> = rx.try_iter().collect();
        for event in events {
            match event {
                Event::Started(Some(started)) => {
                    // BLABLADOR_NO_BROWSER: a test approves by itself and must not open pages on the desk.
                    if std::env::var_os("BLABLADOR_NO_BROWSER").is_none() {
                        ctx.open_url(egui::OpenUrl::new_tab(&started.approve_url));
                    }
                    if let Some(r) = &mut self.key_request {
                        r.state = State::Waiting { code: started.user_code, url: started.approve_url };
                    }
                }
                // An older token generator, or none reachable: the prefilled form, as before the hand-off.
                Event::Started(None) => {
                    ctx.open_url(egui::OpenUrl::new_tab(crate::api::new_key_url()));
                    self.key_request = None;
                    self.key_events = None;
                    self.notice = Some(("Make the key in your browser and paste it into Settings".into(), std::time::Instant::now()));
                }
                Event::Settled(Poll::Approved { token, .. }) => {
                    // Saved exactly as the Save button saves a pasted key.
                    self.key_draft = token.trim().to_string();
                    storage::set_api_key(&self.key_draft);
                    self.api_key = self.key_draft.clone();
                    self.load_models();
                    self.key_request = None;
                    self.key_events = None;
                    self.show_settings = crate::handoff::settings_after_key(self.show_settings, self.settings_for_missing_key);
                    self.settings_for_missing_key = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.notice = Some(("Key saved".into(), std::time::Instant::now()));
                }
                Event::Settled(other) => {
                    let message = blablador_models::handoff::final_message(&other).unwrap_or("The request ended.");
                    if let Some(r) = &mut self.key_request {
                        r.state = State::Ended(message.to_string());
                    }
                }
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("Settings").open(&mut open).default_width(480.0).show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("API key");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.key_draft).password(true).desired_width(260.0));
                    if ui.button("Save").clicked() {
                        storage::set_api_key(&self.key_draft);
                        self.api_key = self.key_draft.trim().to_string();
                        self.load_models();
                    }
                });
                ui.end_row();
                ui.label("");
                self.key_request_ui(ui);
                ui.end_row();

                ui.label("Endpoint");
                ui.horizontal(|ui| {
                    let response = ui.add(egui::TextEdit::singleline(&mut self.settings.endpoint).desired_width(260.0));
                    if response.lost_focus() {
                        if let Some(error) = crate::api::endpoint_error(&self.settings.endpoint) {
                            self.notice = Some((error, std::time::Instant::now()));
                            self.settings.endpoint = crate::api::DEFAULT_ENDPOINT.into();
                        }
                        self.settings.save();
                        self.load_models();
                    }
                    if ui.button("Default").clicked() {
                        self.settings.endpoint = crate::api::DEFAULT_ENDPOINT.into();
                        self.settings.save();
                        self.load_models();
                    }
                });
                ui.end_row();

                ui.label("Wait for answers");
                let label = |m: u64| if m == 0 { "No limit".to_string() } else { format!("{m} minutes") };
                let before = self.settings.timeout_minutes;
                egui::ComboBox::from_id_salt("timeout").selected_text(label(before)).show_ui(ui, |ui| {
                    for minutes in [2, 5, 10, 30, 0] {
                        ui.selectable_value(&mut self.settings.timeout_minutes, minutes, label(minutes));
                    }
                });
                if before != self.settings.timeout_minutes {
                    self.settings.save();
                }
                ui.end_row();

                ui.label("Spoken language");
                ui.horizontal(|ui| {
                    if ui.add(egui::TextEdit::singleline(&mut self.settings.speech_language).hint_text("guess").desired_width(60.0)).lost_focus() {
                        self.settings.speech_language = self.settings.speech_language.trim().to_lowercase();
                        self.settings.save();
                    }
                    ui.weak("for dictation and talking, such as en or de");
                });
                ui.end_row();

                ui.label("Command folder");
                ui.horizontal(|ui| {
                    ui.label(self.settings.workspace.as_deref().unwrap_or("None"));
                    if ui.button("Choose…").clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.settings.workspace = Some(folder.display().to_string());
                            self.settings.save();
                        }
                    }
                    if self.settings.workspace.is_some() && ui.button("Clear").clicked() {
                        self.settings.workspace = None;
                        self.settings.commands = false;
                        self.settings.save();
                    }
                });
                ui.end_row();
            });
            ui.separator();
            let mut changed = ui.checkbox(&mut self.settings.learn, "Learn from every chat (the helper model picks facts to remember)").changed();
            changed |= ui.checkbox(&mut self.settings.search_chats, "Let the model search earlier chats").changed();
            if ui.checkbox(&mut self.settings.dark, "Dark appearance").changed() {
                ctx.set_visuals(if self.settings.dark { egui::Visuals::dark() } else { egui::Visuals::light() });
                changed = true;
            }
            ui.separator();
            ui.label("Custom instructions");
            changed |= ui
                .add(egui::TextEdit::multiline(&mut self.settings.instructions).hint_text("How Blablador should answer, what it should know about you…").desired_rows(4).desired_width(f32::INFINITY))
                .lost_focus();
            if changed {
                self.settings.save();
            }
            ui.separator();
            if self.confirm_delete_all {
                ui.label("Delete every chat? The history is forgotten, so earlier chats can't be searched any more. Memory is kept. This can't be undone.");
                ui.horizontal(|ui| {
                    if ui.button("Delete all chats").clicked() {
                        self.delete_all_chats();
                        self.confirm_delete_all = false;
                    }
                    if ui.button("Keep them").clicked() {
                        self.confirm_delete_all = false;
                    }
                });
            } else if ui.button("Delete all chats…").clicked() {
                self.confirm_delete_all = true;
            }
            if self.confirm_forget_everything {
                ui.label("Delete every chat, every memory, every knowledge base, custom instructions, molecular results and room scans? Your API key and settings stay. This can't be undone.");
                ui.horizontal(|ui| {
                    if ui.button("Forget everything").clicked() {
                        self.forget_everything();
                        self.confirm_forget_everything = false;
                    }
                    if ui.button("Keep them").clicked() {
                        self.confirm_forget_everything = false;
                    }
                });
            } else if ui.button("Forget everything…").on_hover_text("Deletes every chat, memory, knowledge base, custom instruction, molecular result and room scan").clicked() {
                self.confirm_forget_everything = true;
            }
            ui.separator();
            egui::CollapsingHeader::new("Telegram").default_open(true).show(ui, |ui| {
                let api = self.api();
                self.telegram.ui(ui, &api);
            });
            ui.separator();
            ui.weak(format!("Blablador {} · data in {}", env!("CARGO_PKG_VERSION"), storage::data_dir().display()));
            if ui.link("Send feedback").on_hover_text("Opens a new GitHub issue with your version filled in").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(blablador_models::feedback_url(env!("CARGO_PKG_VERSION"), blablador_models::platform_name())));
            }
            ui.weak("Everything saved is encrypted; the key is in the system keyring.");
        });
        if !open {
            self.confirm_delete_all = false;
            self.confirm_forget_everything = false;
        }
        self.show_settings = open;
    }

    fn memory_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_memory;
        egui::Window::new("Memory").open(&mut open).default_width(460.0).show(ctx, |ui| {
            ui.label("What Blablador remembers about you in every chat.");
            ui.horizontal(|ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut self.new_memory).hint_text("Add a fact").desired_width(340.0));
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.button("Add").clicked() || enter) && !self.new_memory.trim().is_empty() {
                    self.memory.lock().unwrap().add(&self.new_memory);
                    self.new_memory.clear();
                }
            });
            ui.separator();
            let memories = self.memory.lock().unwrap().memories.clone();
            if memories.is_empty() {
                ui.weak("Nothing yet.");
            }
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for (number, memory) in memories.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.small_button("✕").on_hover_text("Forget").clicked() {
                            self.memory.lock().unwrap().delete(memory.id);
                        }
                        ui.label(format!("{}. {}", number + 1, memory.text));
                    });
                }
            });
            ui.separator();
            if self.confirm_forget_everything {
                ui.label("Delete every chat and every memory? What Blablador learned about you and the memories you added go too. This can't be undone.");
                ui.horizontal(|ui| {
                    if ui.button("Forget everything").clicked() {
                        self.forget_everything();
                        self.confirm_forget_everything = false;
                    }
                    if ui.button("Keep them").clicked() {
                        self.confirm_forget_everything = false;
                    }
                });
            } else if !memories.is_empty() && ui.button("Forget everything…").clicked() {
                self.confirm_forget_everything = true;
            }
        });
        if !open {
            self.confirm_forget_everything = false;
        }
        self.show_memory = open;
    }

    fn knowledge_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_knowledge;
        egui::Window::new("Knowledge").open(&mut open).default_width(500.0).show(ctx, |ui| {
            ui.label("Documents Blablador searches when a chat uses the knowledge base. Choose them per chat in the Knowledge menu.");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_base).hint_text("New knowledge base").desired_width(300.0));
                if ui.button("Create").clicked() && !self.new_base.trim().is_empty() {
                    self.bases.push(KnowledgeBase {
                        id: Uuid::new_v4(),
                        name: self.new_base.trim().into(),
                        documents: vec![],
                        embedding_model: crate::api::EMBEDDING_MODEL.into(),
                    });
                    self.new_base.clear();
                    knowledge::save_bases(&self.bases);
                }
            });
            ui.separator();
            let mut add = None;
            let mut delete = None;
            let mut remove_document = None;
            egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
                for base in &self.bases {
                    egui::CollapsingHeader::new(format!("{} · {} documents", base.name, base.documents.len())).id_salt(base.id).default_open(true).show(ui, |ui| {
                        if let Some(progress) = self.knowledge_progress.get(&base.id) {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(progress);
                            });
                        }
                        for document in &base.documents {
                            ui.horizontal(|ui| {
                                if ui.small_button("✕").on_hover_text("Remove").clicked() {
                                    remove_document = Some((base.id, document.id));
                                }
                                ui.label(format!("{} · {} passages", document.name, document.chunks));
                            });
                        }
                        ui.horizontal(|ui| {
                            let idle = !self.knowledge_progress.contains_key(&base.id);
                            if ui.add_enabled(idle, egui::Button::new("Add files…")).clicked() {
                                if let Some(files) = rfd::FileDialog::new().add_filter("Documents", &["pdf", "txt", "md", "markdown", "csv", "json", "html", "tex", "rst"]).pick_files() {
                                    add = Some((base.clone(), files));
                                }
                            }
                            if ui.button("Delete base").clicked() {
                                delete = Some(base.id);
                            }
                        });
                    });
                }
            });
            if let Some((base, files)) = add {
                self.add_to_knowledge(base, files);
            }
            if let Some((base, document)) = remove_document {
                knowledge::remove_document(base, document);
                if let Some(b) = self.bases.iter_mut().find(|b| b.id == base) {
                    b.documents.retain(|d| d.id != document);
                }
                knowledge::save_bases(&self.bases);
            }
            if let Some(id) = delete {
                knowledge::delete_base(id);
                self.bases.retain(|b| b.id != id);
                for chat in &mut self.chats {
                    chat.knowledge.retain(|b| *b != id);
                }
                knowledge::save_bases(&self.bases);
                self.save_chats();
            }
        });
        self.show_knowledge = open;
    }

    fn approval_window(&mut self, ctx: &egui::Context) {
        // Another chat's question may have been answered for this server meanwhile.
        let library = self.mcp.clone();
        self.approvals.retain_mut(|a| match &a.ask {
            Ask::Server { id, .. } if library.is_allowed(*id) => {
                if let Some(reply) = a.reply.take() {
                    let _ = reply.send(Approval::Allow);
                }
                false
            }
            _ => true,
        });
        let Some(pending) = self.approvals.first_mut() else { return };
        let mut answer = None;
        let title = self.chats.iter().find(|c| c.id == pending.chat).map(|c| c.title.clone()).unwrap_or_default();
        let heading = match &pending.ask {
            Ask::Command { .. } => "Run this command?".to_string(),
            Ask::Server { name, .. } => format!("Allow MCP calls to {name}?"),
        };
        egui::Window::new(heading).id(egui::Id::unique("approval")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            let (text, detail, choices): (String, &str, &[(&str, Approval)]) = match &pending.ask {
                Ask::Command { command, folder } => (
                    format!("Blablador wants to run a command for “{title}” in {folder}:"),
                    command,
                    &[("Allow", Approval::Allow), ("Allow for this chat", Approval::AllowForChat), ("Don't allow", Approval::Deny)],
                ),
                Ask::Server { name, tool, arguments, .. } => (
                    format!("For “{title}”, Blablador wants to use {tool}. Allowing covers every tool of {name}, in every chat."),
                    arguments,
                    &[("For this session", Approval::AllowForSession), ("Always", Approval::AllowAlways), ("Don't allow", Approval::Deny)],
                ),
            };
            ui.label(text);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| ui.add(egui::Label::new(RichText::new(detail).monospace()).wrap()));
            });
            ui.horizontal(|ui| {
                for (label, choice) in choices {
                    if ui.button(*label).clicked() {
                        answer = Some(*choice);
                    }
                }
            });
        });
        if let Some(answer) = answer {
            let mut pending = self.approvals.remove(0);
            if answer == Approval::AllowForChat {
                self.allowed_chats.insert(pending.chat);
            }
            if let Some(reply) = pending.reply.take() {
                let _ = reply.send(answer);
            }
        }
    }
}

/// The empty chat: a greeting and ideas of what to ask, six at a time, or all of them with "More ideas".
fn welcome(ui: &mut egui::Ui, picked: &[usize], all: bool, greeting: &str, actions: &mut Vec<Action>) {
    let ideas = crate::ideas::all();
    let shown: Vec<usize> = if all { (0..ideas.len()).collect() } else { picked.to_vec() };
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 5.0).max(16.0));
            ui.heading(egui::RichText::new(greeting).size(30.0).strong());
            ui.label(egui::RichText::new("How can I help you today?").size(24.0).weak());
            ui.weak("Ask anything. Attach PDFs or text files, or drop them here.");
            ui.add_space(16.0);
            let width = ui.available_width().min(640.0);
            ui.set_max_width(width);
            let columns = if width > 520.0 { 2 } else { 1 };
            let cell = (width - 8.0 * (columns as f32 - 1.0)) / columns as f32;
            for row in shown.chunks(columns) {
                ui.horizontal(|ui| {
                    for &i in row {
                        let idea = &ideas[i];
                        let button = egui::Button::new(format!("{}  {}", idea.icon, idea.text)).wrap().min_size(egui::vec2(cell, 40.0));
                        if ui.add_sized([cell, 40.0], button).clicked() {
                            actions.push(Action::Idea(idea.action.clone()));
                        }
                    }
                });
                ui.add_space(4.0);
            }
            ui.add_space(6.0);
            if ui.button(if all { "Fewer ideas" } else { "✨ More ideas" }).clicked() {
                actions.push(Action::AllIdeas(!all));
            }
        });
    });
}

/// A picture of media/ as a texture, made the first time it is drawn.
fn texture(ctx: &egui::Context, cache: &mut HashMap<String, Option<egui::TextureHandle>>, name: &str) -> Option<egui::TextureHandle> {
    cache
        .entry(name.to_string())
        .or_insert_with(|| {
            let bytes = media::load(name)?;
            let picture = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let size = [picture.width() as usize, picture.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, picture.as_raw());
            Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
        })
        .clone()
}

/// What a reply made: its pictures, its sound and its videos, each with Save….
fn media_of(ui: &mut egui::Ui, message: &Message, textures: &mut HashMap<String, Option<egui::TextureHandle>>, playing: Option<&str>, actions: &mut Vec<Action>) {
    let stem = message.created.format("Blablador %Y-%m-%d %H.%M").to_string();
    for (number, name) in message.images.iter().enumerate() {
        match texture(ui.ctx(), textures, name) {
            Some(texture) => {
                let width = ui.available_width().min(512.0);
                ui.add(egui::Image::new(&texture).max_size(egui::vec2(width, width)).corner_radius(8.0));
            }
            None => {
                ui.weak("(This picture can't be shown.)");
            }
        }
        if ui.small_button("Save…").on_hover_text("Save the picture").clicked() {
            actions.push(Action::SaveAs(name.clone(), format!("{stem} {}", number + 1)));
        }
    }
    if !message.audio.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for (number, name) in message.audio.iter().enumerate() {
                let part = if message.audio.len() > 1 { format!(" {}", number + 1) } else { String::new() };
                if playing == Some(name.as_str()) {
                    if ui.button(format!("■ Stop{part}")).clicked() {
                        actions.push(Action::StopPlaying);
                    }
                } else if ui.button(format!("▶ Play{part}")).clicked() {
                    actions.push(Action::Play(name.clone()));
                }
                if ui.small_button("Save…").clicked() {
                    actions.push(Action::SaveAs(name.clone(), format!("{stem}{part}")));
                }
            }
        });
    }
    for name in &message.videos {
        egui::Frame::group(ui.style()).corner_radius(8.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🎬").size(28.0));
                ui.vertical(|ui| {
                    ui.strong("Video with sound");
                    ui.horizontal(|ui| {
                        if ui.button("▶ Play").on_hover_text("Opens in the system's player").clicked() {
                            actions.push(Action::OpenVideo(name.clone()));
                        }
                        if ui.button("Save…").clicked() {
                            actions.push(Action::SaveAs(name.clone(), stem.clone()));
                        }
                    });
                });
            });
        });
    }
}

fn user_message(ui: &mut egui::Ui, message: &Message) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        egui::Frame::new().fill(ui.visuals().faint_bg_color.gamma_multiply(2.5)).corner_radius(10.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_max_width(ui.available_width() * 0.8);
            ui.vertical(|ui| {
                for file in &message.attachments {
                    ui.weak(format!("{} {}", if file.picture.is_some() { "🖼" } else { "📄" }, file.name));
                }
                if !message.content.is_empty() {
                    ui.add(egui::Label::new(&message.content).wrap().selectable(true));
                }
            });
        });
    });
}

fn assistant_message(ui: &mut egui::Ui, message: &Message, cache: &mut CommonMarkCache) {
    if !message.reasoning.trim().is_empty() {
        egui::CollapsingHeader::new(RichText::new("Thinking").weak()).id_salt((message.id, "thinking")).default_open(false).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(message.reasoning.trim()).weak()).wrap().selectable(true));
        });
    }
    for step in &message.steps {
        let mark = match step.state {
            StepState::Running => "…",
            StepState::Done => "✔",
            StepState::Failed => "✖",
            StepState::Denied => "⊘",
        };
        let detail = serde_json::from_str::<serde_json::Value>(&step.arguments)
            .ok()
            .and_then(|v| ["query", "url", "command", "fact"].iter().find_map(|k| v[k].as_str().map(String::from)))
            .unwrap_or_default();
        egui::CollapsingHeader::new(RichText::new(format!("{mark} {} {}", step.tool, detail)).weak()).id_salt(step.id).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(&step.result).monospace().small()).wrap().selectable(true));
        });
    }
    if !message.content.is_empty() {
        markdown::show(ui, cache, &message.content, egui::Id::unique(("answer", message.id)));
    }
    if let Some(status) = &message.status {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.weak(status);
        });
    }
    if let Some(error) = &message.error {
        ui.colored_label(Color32::from_rgb(220, 80, 70), error);
    }
    if !message.citations.is_empty() {
        egui::CollapsingHeader::new(RichText::new(format!("Sources · {}", message.citations.len())).weak()).id_salt((message.id, "sources")).show(ui, |ui| {
            for (index, citation) in message.citations.iter().enumerate() {
                let page = citation.page.map(|p| format!(", page {p}")).unwrap_or_default();
                ui.strong(format!("[K{}] {}{}", index + 1, citation.document, page));
                ui.add(egui::Label::new(RichText::new(citation.text.chars().take(400).collect::<String>()).weak()).wrap());
            }
        });
    }
}

impl eframe::App for App {
    /// Closing the app: no plain copies stay behind in the temp folder.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        media::clear_decrypted();
    }


    /// ⌘V carrying a picture, or files copied in Finder, never reaches `update`: `egui-winit` turns ⌘V into the
    /// clipboard's *text* and, when there is none, returns without pushing any event at all — not even the keypress.
    /// So the keystroke is caught here, from the raw input, and the attachment made on the next frame.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let pasted = raw_input.events.iter().any(|event| match event {
            egui::Event::Paste(text) => text.is_empty(),
            egui::Event::Key { key: Key::V, pressed: true, modifiers, .. } => modifiers.command,
            _ => false,
        });
        if pasted && !self.pasted && clipboard::has_attachment() {
            self.pasted = true;
            // The text of a copied file ("/Users/…/shot.png") must not be pasted as well, into whatever has focus.
            raw_input.events.retain(|event| !matches!(event, egui::Event::Paste(_) | egui::Event::Key { key: Key::V, .. }));
        }
        let _ = ctx;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // egui 0.38 hands the app the root Ui; panels attach to it, and the Context still serves
        // windows, input and repaint requests.
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        // Ready to type as soon as the app opens: the window asks the system for the keyboard on its first frame,
        // and the composer takes it once the window has it (below, in the composer). Without this a window that
        // opened behind another, or before the system made it active, waited for a click.
        if ctx.cumulative_pass_nr() == 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if std::env::var_os("BLABLADOR_INPUT_PROBE").is_none() {
                self.update_check.check(&self.runtime, ctx);
            }
        }
        self.update_check.banner(ui);
        self.handle_events();
        self.follow_sound(ctx);
        // A mode belongs to the chat it was chosen in; another chat starts in Text.
        if self.current != self.mode_chat {
            self.mode = Mode::Text;
            self.mode_chat = self.current;
        }
        // CI types into the window and reads back what reached the composer.
        if let Some(path) = std::env::var_os("BLABLADOR_INPUT_PROBE") {
            let (keys, texts, imes) = ctx.input(|i| {
                i.raw.events.iter().fold((0, 0, 0), |(k, t, m), e| match e {
                    egui::Event::Key { .. } => (k + 1, t, m),
                    egui::Event::Text(_) => (k, t + 1, m),
                    egui::Event::Ime(_) => (k, t, m + 1),
                    _ => (k, t, m),
                })
            });
            let counts = ctx.data_mut(|d| {
                let c = d.get_temp_mut_or_default::<(usize, usize, usize)>(egui::Id::unique("probe"));
                *c = (c.0 + keys, c.1 + texts, c.2 + imes);
                *c
            });
            let focused = ctx.memory(|m| m.has_focus(egui::Id::unique("composer")));
            let window = ctx.input(|i| i.viewport().focused);
            let focused = format!("{focused} focus={:?} composer_id={:?}", ctx.memory(|m| m.focused()), egui::Id::unique("composer"));
            let _ = std::fs::write(path, format!("{}\nkeys={} text={} ime={} composer_focused={focused} window_focused={window:?}",
                self.input, counts.0, counts.1, counts.2));
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.attach(dropped);
        }
        // ⌘V with a picture or with files is taken from `raw_input_hook`, which sees the keystroke before egui-winit
        // does: egui-winit turns ⌘V into the clipboard's *text* and, finding none, hands egui no event at all.
        if self.pasted {
            self.pasted = false;
            self.paste_attachment();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::N)) {
            self.new_chat();
        }

        if let Some(command) = self.pending_command.take() {
            self.run_command(ctx, command);
        }
        if let Some(request) = self.proof_pending.take() {
            if let Some(text) = self.proof_in_chat(ctx, request) {
                self.notice = Some((text, std::time::Instant::now()));
            }
        }
        egui::Panel::left("chats").resizable(true).default_size(230.0).show(ui, |ui| self.sidebar(ui));
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            if let Some(error) = self.error.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::from_rgb(220, 80, 70), error);
                    if ui.small_button("✕").clicked() {
                        self.error = None;
                    }
                });
            }
            if let Some((text, at)) = self.notice.clone() {
                if at.elapsed() < std::time::Duration::from_secs(4) {
                    ui.label(egui::RichText::new(text).strong());
                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                } else {
                    self.notice = None;
                }
            }
            ui.add_space(4.0);
        });
        egui::Panel::bottom("composer").show(ui, |ui| self.composer(ui));
        let actions = egui::CentralPanel::default().show(ui, |ui| self.messages(ui)).inner;
        for action in actions {
            match action {
                Action::Regenerate => self.regenerate(),
                Action::Copy(text) => ctx.copy_text(text),
                Action::ReadAloud(id, text) => self.say(format!("read-{id}"), &text),
                Action::Play(name) => self.play_file(name),
                Action::StopPlaying => self.stop_playing(),
                Action::OpenVideo(name) => {
                    if let Err(error) = media::decrypted_copy(&name).and_then(|path| media::open_with_system(&path)) {
                        self.error = Some(format!("{error:#}"));
                    }
                }
                Action::AllIdeas(all) => self.all_ideas = all,
                Action::Idea(action) => {
                    use crate::ideas::Do;
                    match action {
                        Do::Send(text) => {
                            self.input = text;
                            self.send();
                        }
                        Do::Fill(text) => self.input = text,
                        Do::Run(command) => self.pending_command = Some(command),
                        Do::Disappearing => self.new_disappearing_chat(),
                    }
                }
                Action::SaveAs(name, suggested) => {
                    if let Err(error) = media::save_as(&name, &suggested) {
                        self.error = Some(format!("Couldn't save: {error:#}"));
                    }
                }
            }
        }

        self.key_request_events(ctx);
        self.settings_window(ctx);
        self.memory_window(ctx);
        self.knowledge_window(ctx);
        self.mcp_window.show(ctx, &self.mcp, self.runtime.handle());
        let api = self.api();
        self.mapper.window(ctx, &self.runtime, api.clone());
        for (question, answer) in self.mapper.take_notes() {
            self.record(question, answer);
        }
        self.follow_audit();
        self.follow_proof();
        self.proteins.update(ctx, &self.runtime, &api);
        for note in self.proteins.take_notes() {
            self.record(note.question, note.answer);
        }
        self.approval_window(ctx);

        if let Some((id, mut title)) = self.renaming.take() {
            let mut keep = true;
            let mut done = false;
            egui::Window::new("Rename chat").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                let response = ui.text_edit_singleline(&mut title);
                response.request_focus();
                done = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.horizontal(|ui| {
                    done |= ui.button("Rename").clicked();
                    keep = !ui.button("Cancel").clicked();
                });
            });
            if done && !title.trim().is_empty() {
                if let Some(chat) = self.chat_mut(id) {
                    chat.title = title.trim().into();
                }
                self.save_chats();
            } else if keep && !done {
                self.renaming = Some((id, title));
            }
        }
    }
}

/// Lines the message box grows with before it scrolls inside itself.
const COMPOSER_MAX_ROWS: usize = 6;

/// Puts `typed` where the caret is (replacing a selection), or at the end when there is no caret; returns where it
/// went and the caret after it, both in characters.
fn insert_typed(text: &mut String, caret: Option<(usize, usize)>, typed: &str) -> (usize, usize) {
    let count = text.chars().count();
    let (from, to) = match caret {
        Some((a, b)) => (a.min(b).min(count), a.max(b).min(count)),
        None => (count, count),
    };
    let byte = |i: usize| text.char_indices().nth(i).map(|(b, _)| b).unwrap_or(text.len());
    let (bf, bt) = (byte(from), byte(to));
    text.replace_range(bf..bt, typed);
    (from, from + typed.chars().count())
}

/// A `TextEdit` insets its text by 2 points on every side, and a scroll bar takes about this much.
const TEXT_MARGIN: f32 = 2.0;
const SCROLLBAR: f32 = 10.0;

/// How many rows the message box *would* take for this text at this width, at least one.
fn wrapped_lines(ui: &egui::Ui, text: &str, width: f32) -> usize {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let galley = ui.ctx().fonts_mut(|f| f.layout(text.to_owned(), font, ui.visuals().text_color(), width.max(40.0)));
    galley.rows.len().max(1)
}

/// An attached picture's text until the vision model has described it.
const PICTURE_PENDING: &str = "(looking at the picture…)";

/// The system's own fonts behind egui's, for what egui's lack: answers are full of ⁻¹, ≈, α, → and the like, which
/// showed as boxes. Only fallbacks, so the look stays the same; a font that isn't there is skipped.
fn add_system_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = if cfg!(windows) {
        // Emoji (drawn in one colour) and Chinese, Japanese and Korean, which egui's own fonts have none of.
        &["C:\\Windows\\Fonts\\segoeui.ttf", "C:\\Windows\\Fonts\\seguisym.ttf", "C:\\Windows\\Fonts\\cambria.ttc",
          "C:\\Windows\\Fonts\\seguiemj.ttf", "C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\YuGothR.ttc", "C:\\Windows\\Fonts\\malgun.ttf"]
    } else if cfg!(target_os = "macos") {
        &["/System/Library/Fonts/Supplemental/Arial Unicode.ttf", "/System/Library/Fonts/Apple Symbols.ttf"]
    } else {
        &["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
          "/usr/share/fonts/noto/NotoSans-Regular.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf"]
    };
    let mut fonts = egui::FontDefinitions::default();
    for (index, path) in candidates.iter().enumerate() {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let name = format!("system-{index}");
        fonts.font_data.insert(name.clone(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stray_key_goes_where_the_caret_is() {
        let mut text = "héllo world".to_string();
        assert_eq!(super::insert_typed(&mut text, Some((5, 5)), ","), (5, 6));
        assert_eq!(text, "héllo, world");
        assert_eq!(super::insert_typed(&mut text, Some((12, 7)), "you"), (7, 10));
        assert_eq!(text, "héllo, you");
        assert_eq!(super::insert_typed(&mut text, None, "!"), (10, 11));
        assert_eq!(text, "héllo, you!");
    }

    use super::*;

    /// Lays the text out at `width` and counts the rows, as the composer does while it decides its height.
    fn rows(text: &str, width: f32) -> usize {
        let ctx = egui::Context::default();
        let mut rows = 0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| rows = wrapped_lines(ui, text, width));
        });
        output.textures_delta.clear();
        output.shapes.clear();
        rows
    }

    #[test]
    fn the_composer_grows_with_its_text_and_stops_at_six_lines() {
        assert_eq!(rows("", 400.0), 1);
        assert_eq!(rows("one\ntwo\nthree", 400.0), 3);
        // Long wrapped prose takes more than one row, which is what the cap counts.
        let prose = "word ".repeat(200);
        assert!(rows(&prose, 400.0) > COMPOSER_MAX_ROWS, "wrapped text should overflow six rows");
        // The height stops growing at the cap, so the field scrolls instead of eating the conversation.
        let row = 14.0;
        let height = |lines: usize| lines.min(COMPOSER_MAX_ROWS) as f32 * row + 2.0 * TEXT_MARGIN;
        assert_eq!(height(1), row + 4.0);
        assert_eq!(height(COMPOSER_MAX_ROWS), 6.0 * row + 4.0);
        assert_eq!(height(40), 6.0 * row + 4.0);
    }
}
