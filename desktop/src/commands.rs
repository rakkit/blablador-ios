//! `/` commands in the message box: everything the side panel and the toolbar offer, typed instead of clicked, with
//! the same names as the Mac, iPhone and Android apps' + panel commands. One table drives the suggestions shown while
//! typing and what each command does. Only an exact name is a command: "/etc/hosts is…" is sent as a message.

/// What a command does, carried out by the app.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Attach files: a file dialog.
    Files,
    /// Attach what is on the clipboard (a picture or copied files).
    Paste,
    /// Turn a toolbar switch on, off (`Some`) or over (`None`).
    Web(Option<bool>),
    Memory(Option<bool>),
    Commands(Option<bool>),
    Knowledge,
    MemoryWindow,
    Settings,
    /// Settings, at its Telegram section.
    Telegram,
    /// MCP servers.
    Connect,
    Room,
    Proteins,
    /// The folder typed after it, if any; otherwise one is asked for.
    Audit(String),
    Folder(String),
    /// A reply mode (Text, Image, Video, Speech), and what to ask in it at once, if anything was typed after it.
    Mode(crate::media::Mode, String),
    /// Talking with Blablador on, off (`Some`) or over (`None`).
    Talk(Option<bool>),
    /// How much running a command asks first: "default", "careful" or "yolo", as in bla.
    AskMode(&'static str),
    /// `/proof` and what follows it: Lean 4 proofs by bla.
    Proof(String),
}

/// Name, what it does (shown in the suggestions) and whether it takes an argument.
pub const TABLE: &[(&str, &str)] = &[
    ("files", "Attach PDFs, text files or pictures"),
    ("paste", "Attach the picture or files on the clipboard"),
    ("web", "Web search on or off"),
    ("memory", "Memory on or off"),
    ("commands", "Running commands in the folder on or off"),
    ("memories", "See and edit what Blablador remembers"),
    ("knowledge", "Manage knowledge bases"),
    ("connect", "Connected tools: MCP servers"),
    ("folder", "The folder commands run in (/folder PATH)"),
    ("settings", "Open Settings"),
    ("telegram", "Chat with Blablador in Telegram (set up in Settings)"),
    ("room", "3D room from photos"),
    ("proteins", "Fold, design and sample proteins"),
    ("proof", "Prove a theorem in Lean 4 (/proof STATEMENT, setup, paper SLUG, list)"),
    ("audit", "Security audit of a folder by several models (/audit PATH, /audit stop, /audit resume)"),
    ("btw", "Ask something aside, while the reply is written"),
    ("text", "Answers in words again (ends Image, Video or Speech mode)"),
    ("image", "Image mode: draw what is asked, or edit the attached picture (/image ASK)"),
    ("video", "Video mode: a video with sound, from the ask or an attached picture (/video ASK)"),
    ("speech", "Speech mode: Drama 3 says the text (/speech TEXT)"),
    ("yolo", "Run commands without asking (/default asks before what can't be undone again)"),
    ("careful", "Ask before every command that changes something"),
    ("default", "Ask only before commands that can't be undone"),
    ("talk", "Talk with Blablador: listens, answers out loud (/talk off ends it)"),
];

fn switch(arg: &str) -> Option<bool> {
    match arg.to_lowercase().as_str() {
        "on" | "yes" | "true" => Some(true),
        "off" | "no" | "false" => Some(false),
        _ => None,
    }
}

/// The command typed, if the text is one. /btw is not here: it is a question, handled by `aside`.
pub fn parse(text: &str) -> Option<Command> {
    use crate::media::Mode;
    let t = text.trim();
    let rest = t.strip_prefix('/')?;
    let (name, arg) = match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim()),
        None => (rest, ""),
    };
    let expand = |p: &str| -> String {
        match (p.strip_prefix("~/"), std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))) {
            (Some(tail), Some(home)) => std::path::Path::new(&home).join(tail).display().to_string(),
            _ => p.to_string(),
        }
    };
    Some(match name.to_lowercase().as_str() {
        "files" => Command::Files,
        "paste" => Command::Paste,
        "web" => Command::Web(switch(arg)),
        "memory" => Command::Memory(switch(arg)),
        "commands" => Command::Commands(switch(arg)),
        "memories" => Command::MemoryWindow,
        "knowledge" => Command::Knowledge,
        "settings" => Command::Settings,
        "telegram" => Command::Telegram,
        "connect" | "mcp" => Command::Connect,
        "room" => Command::Room,
        "proteins" => Command::Proteins,
        "audit" => Command::Audit(expand(arg)),
        "folder" => Command::Folder(expand(arg)),
        "text" => Command::Mode(Mode::Text, arg.to_string()),
        "image" => Command::Mode(Mode::Image, arg.to_string()),
        "video" => Command::Mode(Mode::Video, arg.to_string()),
        "speech" => Command::Mode(Mode::Speech, arg.to_string()),
        "talk" => Command::Talk(switch(arg)),
        "yolo" => Command::AskMode("yolo"),
        "careful" => Command::AskMode("careful"),
        "default" => Command::AskMode("default"),
        "proof" => Command::Proof(arg.to_string()),
        _ => return None,
    })
}

/// The commands matching what is typed, while it is a lone `/word` with no space yet.
pub fn suggestions(text: &str) -> Vec<(&'static str, &'static str)> {
    let Some(typed) = text.strip_prefix('/') else { return Vec::new() };
    if typed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let typed = typed.to_lowercase();
    TABLE.iter().filter(|(name, _)| name.starts_with(&typed)).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_names_are_commands() {
        assert_eq!(parse("/web"), Some(Command::Web(None)));
        assert_eq!(parse("/telegram"), Some(Command::Telegram));
        assert_eq!(parse(" /WEB off "), Some(Command::Web(Some(false))));
        assert_eq!(parse("/audit /src/shop"), Some(Command::Audit("/src/shop".into())));
        assert_eq!(parse("/audit"), Some(Command::Audit(String::new())));
        assert_eq!(parse("/proof √2 is irrational"), Some(Command::Proof("√2 is irrational".into())));
        assert_eq!(parse("/proof"), Some(Command::Proof(String::new())));
        assert_eq!(parse("/etc/hosts is a file"), None);
        assert_eq!(parse("/webs"), None);
        assert_eq!(parse("/connect"), Some(Command::Connect));
        assert_eq!(parse("/mcp"), Some(Command::Connect));
        assert_eq!(parse("/connected"), None);
        assert_eq!(parse("please /web"), None);
        assert_eq!(parse("/btw what time is it"), None, "a question, not a command");
    }

    #[test]
    fn modes_take_what_to_ask() {
        use crate::media::Mode;
        assert_eq!(parse("/image"), Some(Command::Mode(Mode::Image, String::new())));
        assert_eq!(parse("/image a potato on the moon"), Some(Command::Mode(Mode::Image, "a potato on the moon".into())));
        assert_eq!(parse("/VIDEO  waves at night "), Some(Command::Mode(Mode::Video, "waves at night".into())));
        assert_eq!(parse("/speech Guten Morgen"), Some(Command::Mode(Mode::Speech, "Guten Morgen".into())));
        assert_eq!(parse("/text"), Some(Command::Mode(Mode::Text, String::new())));
        assert_eq!(parse("/talk"), Some(Command::Talk(None)));
        assert_eq!(parse("/talk off"), Some(Command::Talk(Some(false))));
        assert_eq!(parse("/images"), None);
        assert_eq!(parse("/yolo"), Some(Command::AskMode("yolo")));
        assert_eq!(parse("/careful"), Some(Command::AskMode("careful")));
        let names: Vec<&str> = suggestions("/ta").iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["talk"]);
    }

    #[test]
    fn suggests_while_the_name_is_typed() {
        let names: Vec<&str> = suggestions("/me").iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["memory", "memories"]);
        assert!(suggestions("/web on").is_empty());
        assert!(suggestions("hello").is_empty());
        assert_eq!(suggestions("/").len(), TABLE.len());
        // Every name in the table does something (or is /btw, which aside handles).
        for (name, _) in TABLE {
            assert!(*name == "btw" || parse(&format!("/{name}")).is_some(), "{name}");
        }
    }
}
