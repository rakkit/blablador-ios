//! End to end: the agent against a fake OpenAI-compatible server that streams scripted replies.

use crate::agent::Agent;
use crate::llm::Usage;
use crate::plugin::{Host, Plugin, Session as PluginSession, ToolOutput};
use crate::plugins::{checkpoints::Checkpoints, core_tools::CoreTools, openai, permissions};
use crate::session::Session;
use crate::ui::{Approval, Ui};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Serves one scripted SSE reply per request and keeps the request bodies.
fn fake_server(replies: Vec<Vec<Value>>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            // The model list (the prompt asks what is behind a name): an empty one, which spends no scripted reply.
            if first.starts_with("GET") {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}");
                continue;
            }
            let Some(chunks) = replies.next() else { break };
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            let mut out = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n");
            for c in chunks {
                out.push_str(&format!("data: {c}\n\n"));
            }
            out.push_str("data: [DONE]\n\n");
            stream.write_all(out.as_bytes()).unwrap();
        }
    });
    (address, seen)
}

#[derive(Default)]
struct Recorder {
    text: String,
    tools: Vec<(String, ToolOutput)>,
    asked: Vec<String>,
    answer: Option<Approval>,
}

impl Ui for Recorder {
    fn text(&mut self, text: &str) {
        self.text.push_str(text);
    }
    fn thinking(&mut self, _text: &str) {}
    fn end_reply(&mut self) {}
    fn tool_start(&mut self, _name: &str, _summary: &str) {}
    fn tool_end(&mut self, name: &str, output: &ToolOutput) {
        self.tools.push((name.into(), output.clone()));
    }
    fn approve(&mut self, name: &str, _summary: &str, _reason: &str) -> Approval {
        self.asked.push(name.into());
        self.answer.unwrap_or(Approval::No)
    }
    fn notice(&mut self, _text: &str) {}
    fn error(&mut self, _text: &str) {}
    fn usage(&mut self, _usage: &Usage) {}
}

fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id, "function": {"name": name, "arguments": args.to_string()}}]}, "finish_reason": "tool_calls"}]})
}

fn text(t: &str) -> Value {
    json!({"choices": [{"delta": {"content": t}, "finish_reason": "stop"}]})
}

fn agent(address: &str, dir: &std::path::Path, mode: permissions::Mode) -> Agent {
    let provider = openai::OpenAi::new(address, "test-key".into(), false).unwrap();
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(openai::OpenAiPlugin::new(provider)),
        Arc::new(permissions::Permissions::new(mode, &[], &[], &[], false)),
        Arc::new(CoreTools::new()),
        Arc::new(Checkpoints::default()),
    ];
    let host = Host::new(plugins);
    let provider = host.provider("openai").unwrap();
    Agent::new(host, provider, Session::new(dir, "m"), "m".into())
}

fn temp() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bla-e2e-{}", crate::util::random_hex(8)));
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn runs_tools_until_the_answer() {
    let dir = temp();
    let (address, seen) = fake_server(vec![
        vec![call("c1", "write", json!({"path": "hello.txt", "content": "hi\n"}))],
        vec![call("c2", "read", json!({"path": "hello.txt"}))],
        vec![text("Done: hello.txt says hi.")],
    ]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder::default();
    agent.turn("make hello.txt", &mut ui).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("hello.txt")).unwrap(), "hi\n");
    assert_eq!(ui.text, "Done: hello.txt says hi.");
    assert_eq!(ui.tools.len(), 2);
    assert!(ui.asked.is_empty());
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 3);
    // The last request carries the whole history: user, call, result, call, result.
    let messages = requests[2]["messages"].as_array().unwrap();
    assert_eq!(messages.iter().map(|m| m["role"].as_str().unwrap()).collect::<Vec<_>>(), ["system", "user", "assistant", "tool", "assistant", "tool"]);
    assert!(messages[5]["content"].as_str().unwrap().contains("1\thi"));
    // read, write, edit, bash, bash_output, bash_kill, job_status, glob, grep: reading and stopping what bash leaves
    // running belong beside bash, so core-tools hands out all nine.
    assert_eq!(requests[0]["tools"].as_array().unwrap().len(), 9);
    // Everything is in the session log.
    let back = Session::open(&agent.session.id).unwrap();
    assert_eq!(back.messages.len(), 6);
    // /undo removes the file the turn created.
    assert!(matches!(agent.command("undo", ""), Some(Ok(_))));
    assert!(!dir.join("hello.txt").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn asks_and_respects_no() {
    let dir = temp();
    let (address, _) = fake_server(vec![vec![call("c1", "bash", json!({"command": "rm made-it"}))], vec![text("ok")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder { answer: Some(Approval::No), ..Default::default() };
    agent.turn("run it", &mut ui).unwrap();
    assert_eq!(ui.asked, ["bash"]);
    let result = agent.session.messages.iter().find(|m| m.role == "tool").unwrap();
    assert!(result.content.contains("declined"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn ordinary_commands_run_without_asking() {
    let dir = temp();
    let command = "touch made-it && rg -n 'a|b' . | head -3";
    let (address, _) = fake_server(vec![vec![call("c1", "bash", json!({"command": command}))], vec![text("ok")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder::default();
    agent.turn("make it", &mut ui).unwrap();
    assert!(ui.asked.is_empty(), "asked: {:?}", ui.asked);
    assert!(dir.join("made-it").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bad_arguments_and_unknown_tools_are_answered() {
    let dir = temp();
    let broken = json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": "a", "function": {"name": "read", "arguments": "{not json"}},
        {"index": 1, "id": "b", "function": {"name": "nope", "arguments": "{}"}}
    ]}, "finish_reason": "tool_calls"}]});
    let (address, _) = fake_server(vec![vec![broken], vec![text("sorry")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder::default();
    agent.turn("x", &mut ui).unwrap();
    let results: Vec<_> = agent.session.messages.iter().filter(|m| m.role == "tool").map(|m| m.content.clone()).collect();
    assert!(results[0].contains("not valid JSON"));
    assert!(results[1].contains("no tool called nope"));
    let _ = std::fs::remove_dir_all(dir);
}

// ── goals ────────────────────────────────────────────────────────────────────

/// Stands in for the plan plugin: a goal the user set and hasn't settled, which keeps the turn going.
struct AlwaysOnAGoal;

impl Plugin for AlwaysOnAGoal {
    fn name(&self) -> &str {
        "goal-test"
    }
    fn description(&self) -> &str {
        "a goal that is never settled"
    }
    fn goal_open(&self, _session: &PluginSession) -> bool {
        true
    }
    fn turn_end(&self, _session: &PluginSession, _messages: &[crate::llm::Message]) -> Option<String> {
        Some("keep going".into())
    }
}

fn scripted_tool_calls(count: usize) -> Vec<Vec<Value>> {
    (0..count).map(|i| vec![call(&format!("c{i}"), "bash", json!({"command": "true"}))]).collect()
}

#[test]
fn a_goal_gets_the_goal_step_budget() {
    let dir = temp();
    let (address, seen) = fake_server(scripted_tool_calls(5));
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    agent.host.plugins.push(Arc::new(AlwaysOnAGoal));
    agent.max_steps = 2;
    agent.goal_max_steps = 4;
    let mut ui = Recorder::default();
    agent.turn("work on the goal", &mut ui).unwrap();
    // The ordinary limit of 2 does not apply, and the budget bounds the continuations too: 4 steps and the
    // wrap-up request without tools.
    assert_eq!(seen.lock().unwrap().len(), 5);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn without_a_goal_the_ordinary_limit_applies() {
    let dir = temp();
    let (address, seen) = fake_server(scripted_tool_calls(4));
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    agent.max_steps = 2;
    agent.goal_max_steps = 4;
    let mut ui = Recorder::default();
    agent.turn("just do these two", &mut ui).unwrap();
    // Two steps, then the wrap-up request without tools.
    assert_eq!(seen.lock().unwrap().len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

// ── voice ────────────────────────────────────────────────────────────────────

use crate::voice::{self, Cutter};
use std::collections::VecDeque;

/// The answer is cut where a sentence ends, and only where one does: 3.8 and alias-fast stay whole.
#[test]
fn speaks_whole_sentences() {
    let mut c = Cutter::default();
    assert!(c.feed("The bond is 3.8 Å").is_empty());
    assert_eq!(c.feed(" wide. And the "), vec!["The bond is 3.8 Å wide."]);
    assert!(c.feed("model is alias-fast").is_empty());
    assert_eq!(c.flush().as_deref(), Some("And the model is alias-fast"));
}

/// Markdown is for the eye: the voice gets the words without the decoration.
#[test]
fn speech_drops_the_markdown() {
    let mut c = Cutter::default();
    assert_eq!(c.feed("- **One** thing matters.\n"), vec!["One thing matters."]);
    assert_eq!(c.feed("## A heading\n"), vec!["A heading"]);
    // A rule or a stray bullet is nothing to say.
    assert!(c.feed("---\n").is_empty());
}

/// Code is shown, not read out character by character.
#[test]
fn code_is_not_read_aloud() {
    let mut c = Cutter::default();
    assert_eq!(c.feed("```rust\n"), vec!["Code, on the screen."]);
    assert!(c.feed("fn main() { println!(\"hi\"); }\n").is_empty());
    assert!(c.feed("```\n").is_empty());
    assert_eq!(c.feed("That is the whole thing.\n"), vec!["That is the whole thing."]);
}

/// The microphone hears the loudspeaker; words we just said are not a new question.
#[test]
fn our_own_voice_is_not_a_question() {
    let spoken: VecDeque<String> = ["the", "bond", "is", "three", "point", "eight", "angstrom", "wide"].iter().map(|s| s.to_string()).collect();
    let heard = |t: &str| t.split(' ').filter(|w| w.len() > 1).map(|w| w.to_lowercase()).collect::<Vec<_>>();
    assert!(voice::is_echo(&heard("the bond is three point eight angstrom"), &spoken));
    assert!(!voice::is_echo(&heard("now fold the other sequence instead"), &spoken));
    // Nothing heard is not a question either.
    assert!(voice::is_echo(&[], &spoken));
}

/// "Stop" in a short turn means be quiet, in any language people talk to bla in; it is never sent
/// to the model as a question. A stop word inside a longer sentence is just a word.
#[test]
fn stop_in_any_language() {
    let heard = |t: &str| t.split(' ').filter(|w| w.len() > 1).map(|w| w.to_lowercase()).collect::<Vec<_>>();
    for stop in ["stop", "Para!", "chega já", "pare por favor", "Stopp", "arrête", "그만해", "די", "תפסיק", "やめて", "хватит", "停止", "basta"] {
        let words: Vec<String> = stop.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(|w| w.to_lowercase()).collect();
        assert!(voice::is_stop(&words), "{stop}");
    }
    assert!(!voice::is_stop(&heard("vamos para a próxima parte da aula por favor")));
    assert!(!voice::is_stop(&heard("explain the heat equation")));
    assert!(!voice::is_stop(&[]));
}

/// The conversation keeps the language of its first turn: a short turn Whisper hears as another
/// language is written down again in ours, a long one in another language switches.
#[test]
fn the_language_of_the_first_turn_is_kept() {
    assert_eq!(voice::settle_language(None, Some("pt"), 3), (Some("pt".into()), false));
    assert_eq!(voice::settle_language(Some("pt"), Some("he"), 2), (Some("pt".into()), true));
    assert_eq!(voice::settle_language(Some("pt"), Some("pt"), 2), (Some("pt".into()), false));
    assert_eq!(voice::settle_language(Some("pt"), Some("en"), 9), (Some("en".into()), false));
    assert_eq!(voice::iso639_1("Portuguese"), "pt");
    assert_eq!(voice::iso639_1("ko"), "ko");
}

/// The local voice for a language: Brazilian for pt, a real voice rather than a novelty one.
#[test]
fn a_real_local_voice_per_language() {
    let listing = "Bells               en_US    # Hello!\nEddy (Portuguese (Brazil)) pt_BR    # Olá\nJoana               pt_PT    # Olá!\nLuciana             pt_BR    # Olá, meu nome é Luciana.\nSamantha            en_US    # Hello!\nYuna                ko_KR    # 안녕하세요";
    assert_eq!(voice::pick_voice(listing, "pt").as_deref(), Some("Luciana"));
    assert_eq!(voice::pick_voice(listing, "en").as_deref(), Some("Samantha"));
    assert_eq!(voice::pick_voice(listing, "ko").as_deref(), Some("Yuna"));
    assert_eq!(voice::pick_voice(listing, "he"), None);
}

/// What we send Whisper is a WAV file it can read, and what comes back reads the same way.
#[test]
fn wav_survives_the_round_trip() {
    let samples: Vec<f32> = (0..1600).map(|i| (i as f32 / 16.0).sin() * 0.5).collect();
    let wav = voice::wav16(&samples, 16_000);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(wav.len(), 44 + samples.len() * 2);
    let (back, rate) = voice::decode(&wav).unwrap();
    assert_eq!(rate, 16_000);
    assert_eq!(back.len(), samples.len());
    for (a, b) in samples.iter().zip(&back) {
        assert!((a - b).abs() < 0.001, "{a} became {b}");
    }
}

/// A sound file in no format we know is a message, not a panic.
#[test]
fn unreadable_speech_is_an_error() {
    assert!(voice::decode(b"not a sound file at all").is_err());
    assert!(voice::decode(&[]).is_err());
}

// ── telegram ─────────────────────────────────────────────────────────────────

/// Answers Telegram's bot API: one message to deliver, and every call is kept.
fn fake_telegram(message: Value) -> (String, Arc<Mutex<Vec<(String, Value)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        let mut delivered = false;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let method = first.split('/').nth(2).unwrap_or("").split_whitespace().next().unwrap_or("").to_string();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push((method.clone(), body));
            let result = match method.as_str() {
                "getMe" => json!({"username": "bla_test_bot"}),
                // The message is handed over once; after that the poll comes back empty.
                "getUpdates" if !delivered => {
                    delivered = true;
                    json!([{"update_id": 1, "message": message}])
                }
                _ => json!([]),
            };
            let payload = json!({"ok": true, "result": result}).to_string();
            // One request per connection: without this the client keeps it open for the next call,
            // which this loop never reads, and the bridge waits for an answer that cannot come.
            let out = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(out.as_bytes());
        }
    });
    (base, seen)
}

/// Runs the bridge until it has dealt with the one message, then stops it.
fn serve_once(agent: &mut Agent, base: &str, allowed: Vec<i64>, calls: &Arc<Mutex<Vec<(String, Value)>>>) {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    let watch = calls.clone();
    std::thread::spawn(move || {
        // The turn is over once something has been said back, whether an answer or a refusal.
        for _ in 0..400 {
            if watch.lock().unwrap().iter().any(|(m, _)| m == "sendMessage") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let options = crate::telegram::Options {
        token: "test-token".into(),
        allowed,
        groups: false,
        speak: false,
        language: None,
        endpoint: "http://127.0.0.1:1/v1".into(),
        key: "k".into(),
        stop,
        api: base.to_string(),
    };
    crate::telegram::serve(agent, options).unwrap();
}

/// A message from an allowed chat is answered in that chat.
#[test]
fn telegram_answers_an_allowed_chat() {
    let dir = temp();
    let (address, _) = fake_server(vec![vec![text("The folder holds one file.")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let (base, calls) = fake_telegram(json!({"chat": {"id": 4242}, "from": {"username": "surak"}, "text": "what is here?"}));
    serve_once(&mut agent, &base, vec![4242], &calls);
    let calls = calls.lock().unwrap();
    let sent: Vec<&Value> = calls.iter().filter(|(m, _)| m == "sendMessage").map(|(_, b)| b).collect();
    assert!(!sent.is_empty(), "nothing was sent back: {calls:?}");
    assert_eq!(sent[0].get("chat_id").and_then(|c| c.as_i64()), Some(4242));
    assert!(sent.iter().any(|b| b.get("text").and_then(|t| t.as_str()) == Some("The folder holds one file.")), "answers: {sent:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A message from anyone else never reaches the model.
#[test]
fn telegram_refuses_a_stranger() {
    let dir = temp();
    let (address, asked) = fake_server(vec![vec![text("should never run")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let (base, calls) = fake_telegram(json!({"chat": {"id": 9999}, "from": {"username": "nobody"}, "text": "delete everything"}));
    serve_once(&mut agent, &base, vec![4242], &calls);
    assert!(asked.lock().unwrap().is_empty(), "the model was asked anyway");
    let calls = calls.lock().unwrap();
    let sent: Vec<&Value> = calls.iter().filter(|(m, _)| m == "sendMessage").map(|(_, b)| b).collect();
    assert_eq!(sent.len(), 1, "sent: {sent:?}");
    assert!(sent[0].get("text").and_then(|t| t.as_str()).unwrap_or_default().contains("not yours"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A group chat is refused unless groups were asked for: everyone in it could give orders.
#[test]
fn telegram_refuses_a_group_chat() {
    let dir = temp();
    let (address, asked) = fake_server(vec![vec![text("should never run")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let (base, calls) = fake_telegram(json!({"chat": {"id": 4242, "type": "supergroup"}, "from": {"username": "surak"}, "text": "delete everything"}));
    serve_once(&mut agent, &base, vec![4242], &calls);
    assert!(asked.lock().unwrap().is_empty(), "the model was asked anyway");
    let calls = calls.lock().unwrap();
    let sent: Vec<&Value> = calls.iter().filter(|(m, _)| m == "sendMessage").map(|(_, b)| b).collect();
    assert_eq!(sent.len(), 1, "sent: {sent:?}");
    assert!(sent[0].get("text").and_then(|t| t.as_str()).unwrap_or_default().contains("group"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Long answers are cut where a line ends, not in the middle of a word.
#[test]
fn long_answers_are_split() {
    let text = format!("{}\n\n{}", "a".repeat(3000), "b".repeat(2000));
    let pieces = crate::telegram::split(&text, 4000);
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0].len(), 3000);
    assert_eq!(pieces[1].len(), 2000);
    // A word longer than the limit still has to be cut somewhere, and nothing is lost.
    let long = "x".repeat(9000);
    let pieces = crate::telegram::split(&long, 4000);
    assert_eq!(pieces.iter().map(|p| p.len()).sum::<usize>(), 9000);
}

/// The cut at 4000 bytes can fall inside a character: a German answer, Japanese, an emoji.
#[test]
fn splitting_never_cuts_a_character_in_two() {
    for text in ["ü".repeat(5000), "あ".repeat(3000), "😀".repeat(2000), format!("a{}", "é".repeat(4000))] {
        let pieces = crate::telegram::split(&text, 4000);
        assert!(pieces.iter().all(|p| p.len() <= 4000));
        assert_eq!(pieces.concat(), text);
    }
}

#[test]
fn new_key_link_names_this_machine() {
    assert_eq!(crate::key_name(Some("lab-mac\n")), "bla (command line) on lab-mac");
    assert_eq!(crate::key_name(None), "bla (command line)");
    let url = crate::new_key_url();
    assert!(url.starts_with("https://token.blablador.fz-juelich.de/tokens/new?name=bla%20%28command%20line%29"), "{url}");
    assert!(url.ends_with("&days=365"), "{url}");
}

/// A token generator that answers each request with the next canned (status, body), recording the bodies it got.
fn fake_token_generator(answers: Vec<(u16, &'static str)>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for (status, body) in answers {
            let Ok((stream, _)) = listener.accept() else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            let mut length = 0;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                if h.trim().is_empty() { break; }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") { length = v.trim().parse().unwrap(); }
            }
            let mut buf = vec![0; length];
            reader.read_exact(&mut buf).unwrap();
            log.lock().unwrap().push(format!("{path} {}", String::from_utf8_lossy(&buf)));
            let mut stream = stream;
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (base, seen)
}

#[test]
fn handoff_starts_polls_backs_off_and_collects_the_key() {
    use blablador_models::handoff::Poll;
    let (base, seen) = fake_token_generator(vec![
        (201, r#"{"request_id":"secret-id","user_code":"WDJB-MJHT","approve_url":"https://t/key-requests/WDJB-MJHT","expires_in":600,"interval":1}"#),
        (200, r#"{"status":"pending"}"#),
        (429, ""),
        (200, r#"{"status":"approved","token":"blablador-new","name":"bla","expires_at":"2027-12-01T00:00:00+00:00"}"#),
    ]);
    let started = crate::handoff::start(&base, "bla (command line) on lab").unwrap();
    assert_eq!(started.user_code, "WDJB-MJHT");
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = std::sync::atomic::AtomicBool::new(false);
    crate::handoff::wait(&base, &started, &stop, std::time::Duration::from_millis(5), &tx);
    assert_eq!(rx.recv().unwrap(), Poll::Approved { token: "blablador-new".into(), name: "bla".into(), expires_at: "2027-12-01T00:00:00+00:00".into() });
    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("/api/v1/key-requests {") && seen[0].contains(r#""name":"bla (command line) on lab""#) && seen[0].contains(r#""days":365"#), "{seen:?}");
    assert!(!seen[0].contains("return_url"));
    assert_eq!(seen[1], r#"/api/v1/key-requests/poll {"request_id":"secret-id"}"#);
    assert_eq!(seen.len(), 4);
}

#[test]
fn handoff_reports_a_denial_and_falls_back_without_a_server() {
    use blablador_models::handoff::Poll;
    let (base, _) = fake_token_generator(vec![
        (201, r#"{"request_id":"r","user_code":"AAAABBBB","approve_url":"https://t/x","expires_in":600,"interval":1}"#),
        (200, r#"{"status":"denied"}"#),
    ]);
    let started = crate::handoff::start(&base, "bla").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::handoff::wait(&base, &started, &std::sync::atomic::AtomicBool::new(false), std::time::Duration::from_millis(5), &tx);
    assert_eq!(rx.recv().unwrap(), Poll::Denied);
    // An older token generator answers 404; nothing listening at all is the same: the prefilled form instead.
    let (old, _) = fake_token_generator(vec![(404, "Not Found")]);
    assert!(crate::handoff::start(&old, "bla").is_none());
    assert!(crate::handoff::start("http://127.0.0.1:9", "bla").is_none());
}

#[test]
fn drama_mp3_speech_decodes_to_mono_samples() {
    // A quarter of a second of 440 Hz at 24 kHz, the rate Drama 3 speaks at (testdata/tone-24k.mp3, made with ffmpeg).
    let (samples, rate) = voice::decode(include_bytes!("../testdata/tone-24k.mp3")).expect("decodes");
    assert_eq!(rate, 24_000);
    assert!((5_000..8_000).contains(&samples.len()), "{} samples", samples.len());
    let loudest = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    // ffmpeg's sine source plays at 1/8 of full scale.
    assert!((0.1..0.15).contains(&loudest), "a tone at 1/8 volume, not silence: {loudest}");
}

#[test]
fn https_is_set_up_without_a_bundled_list_of_authorities() {
    // Debian's ureq has no bundled roots: unless bla asks for the system's verifier, the first https request aborts
    // the program ("requires feature: platform-verifier"). Port 1 on this machine refuses, so this needs no network.
    let agent = crate::http::agent(std::time::Duration::from_secs(2), Some(std::time::Duration::from_secs(2)));
    assert!(agent.get("https://127.0.0.1:1/").call().is_err());
}

#[test]
fn commands_get_no_pager_and_no_password_prompt() {
    // Either would open /dev/tty and draw over the chat screen, then wait for a key nobody can send.
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "echo \"$PAGER|$GIT_PAGER|$GIT_TERMINAL_PROMPT\""]);
    let done = crate::util::run(command, &[], std::time::Duration::from_secs(10), &std::sync::atomic::AtomicBool::new(false)).unwrap();
    assert_eq!(String::from_utf8_lossy(&done.stdout).trim(), "cat|cat|0");
}

/// The resume picker searches everything said, not only titles; title matches come first.
#[test]
fn sessions_are_found_by_what_was_said() {
    use crate::picker::{search, Entry};
    let entry = |id: &str, title: &str, text: &str, when: f64| Entry { id: id.into(), branch: None, local: false, preview: text.into(), title: title.into(), place: "/tmp".into(), when, text: text.into() };
    let all = vec![
        entry("a", "make a deck", "we fixed the chat history so the app and bla share it", 3.0),
        entry("b", "fixing history", "talked about something", 2.0),
        entry("c", "weather", "sunny", 1.0),
    ];
    let ids: Vec<&str> = search(&all, "history").iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["b", "a"]);
    assert_eq!(search(&all, "fixed history").iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["a"]);
    assert_eq!(search(&all, "").len(), 3);
    assert!(search(&all, "nothing like this").is_empty());
}

/// What the app keeps of a bla session: questions and answers only, and nothing before there is an answer.
#[test]
fn the_app_gets_questions_and_answers() {
    use crate::llm::Message;
    let mut s = crate::session::Session::new(std::path::Path::new("/tmp"), "m");
    s.messages.push(Message::user("fix the history\nplease"));
    assert!(crate::app_chats::chat_json(&s, "m").is_none());
    s.messages.push(Message::tool("x", "tool output"));
    s.messages.push(Message::assistant_text("Done."));
    let chat = crate::app_chats::chat_json(&s, "m").unwrap();
    assert_eq!(chat["title"], "fix the history");
    assert_eq!(chat["messages"].as_array().unwrap().len(), 2);
    assert_eq!(chat["cliSession"], s.id.as_str());
}

#[test]
fn the_last_step_reports_instead_of_stopping_mid_air() {
    let dir = temp();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let (address, seen) = fake_server(vec![
        vec![call("c1", "read", json!({"path": "a.txt"}))],
        vec![call("c2", "read", json!({"path": "a.txt", "offset": 1}))],
        // Asked to wrap up, it tries one more call anyway: that call is not run.
        vec![call("c3", "write", json!({"path": "b.txt", "content": "b"}))],
    ]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    agent.max_steps = 2;
    let mut ui = Recorder::default();
    agent.turn("look at a.txt", &mut ui).unwrap();
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 3);
    // The extra request has no tools and says why.
    assert!(requests[2].get("tools").is_none_or(|t| t.as_array().is_none_or(|a| a.is_empty())), "{}", requests[2]["tools"]);
    let messages = requests[2]["messages"].as_array().unwrap();
    assert!(messages.last().unwrap()["content"].as_str().unwrap().contains("last step"));
    assert!(!dir.join("b.txt").exists());
    // Its call still gets an answer, so the history stays valid for the next message.
    assert_eq!(agent.session.messages.last().unwrap().role, "tool");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_same_call_over_and_over_is_pointed_out() {
    let dir = temp();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let same = || vec![call("c", "read", json!({"path": "a.txt"}))];
    let (address, seen) = fake_server(vec![same(), same(), same(), vec![text("ok")]]);
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder::default();
    agent.turn("look", &mut ui).unwrap();
    let requests = seen.lock().unwrap();
    let results = |i: usize| -> Vec<String> {
        requests[i]["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap().to_string()).collect()
    };
    assert!(!results(2).iter().any(|r| r.contains("exact call")), "twice is fine");
    assert!(results(3).last().unwrap().contains("this exact call 3 times"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resume_flags_keep_the_question_separate() {
    let parse = |args: &[&str]| crate::parse(args.iter().map(|s| s.to_string()).collect());
    let a = parse(&["-r", "--all", "history changes"]).unwrap();
    assert!(a.all && a.words.is_empty());
    assert_eq!(a.resume.as_deref(), Some("history changes"));
    let b = parse(&["--resume", "session-id", "next question"]).unwrap();
    assert_eq!(b.resume.as_deref(), Some("session-id"));
    assert_eq!(b.words, ["next question"]);
    assert_eq!(parse(&["-r"]).unwrap().resume.as_deref(), Some(""));
    assert!(parse(&["--all"]).is_err());
}

/// One way to choose a model: the picker. What is typed after /model narrows it, and what it sends back is the exact
/// name — Blablador's names are long and have spaces ("01 - GPT-OSS-120b - an open model …"), so nobody is asked to type
/// one, and nothing after a name is mistaken for an effort.
#[test]
fn model_opens_the_picker_narrowed_to_what_was_typed() {
    let long = "01 - GPT-OSS-120b - an open model released by OpenAI in August 2025";
    let choices = vec![
        ("alias-fast".to_string(), "alias-fast".to_string(), String::new(), true),
        (long.to_string(), long.to_string(), String::new(), false),
        ("Qwen3 Coder high".to_string(), "Qwen3 Coder high".to_string(), String::new(), false),
    ];
    let picker = crate::tui::Picker::new("Model", "model", choices.clone()).filtered("gpt-oss");
    assert_eq!(picker.first_choice().as_deref(), Some(format!("/model {long}").as_str()), "narrowed, and the whole name comes back");
    let picker = crate::tui::Picker::new("Model", "model", choices).filtered("coder high");
    assert_eq!(picker.first_choice().as_deref(), Some("/model Qwen3 Coder high"), "a name ending in an effort word is a name");
}

/// The agent limits are settings a person changes, so they are on /config, and /status says how many agents are
/// running against them.
#[test]
fn config_and_status_show_the_agent_limits() {
    let dir = std::env::temp_dir().join(format!("bla-limits-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    let agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    let mut settings = crate::config::Settings { max_agents: 6, max_agent_depth: 2, ..Default::default() };
    settings.permissions.allow = vec!["bash(git status)".into(), "bash(cargo test*)".into()];
    settings.permissions.deny = vec!["bash(rm -rf *)".into()];
    settings.plugins.disabled = vec!["web".into()];
    settings.hooks = json!({"PreToolUse": [{"matcher": "bash", "hooks": [{"type": "command", "command": "guard.sh"}]}]});
    // Both views of the Config tab: what is changed there, and what is set elsewhere.
    let mut elsewhere = crate::panel::build(&agent, &settings, 0, "default").at("config");
    elsewhere.sub = 1;
    let config = format!("{}\n{}", crate::panel::build(&agent, &settings, 0, "default").at("config").text(), elsewhere.text());
    if std::env::var_os("BLA_SHOW_PAGE").is_some() {
        println!("{config}");
    }
    assert!(config.contains("Agents at once") && config.contains("Agent depth"), "{config}");
    // Every setting is on the page, not only the ones with a control.
    for shown in ["What auto means", "Lines before folding", "bash(cargo test*)", "bash(rm -rf *)", "web", "PreToolUse (1)", "BLA_NO_UPDATE_CHECK", "This project"] {
        assert!(config.contains(shown), "{shown} missing:\n{config}");
    }
    // Paths are not offered on a page that writes the settings file they would move.
    assert!(!config.contains("BLA_HOME") && !config.contains("BLA_PROOF_HOME"), "{config}");
    let status = crate::panel::build(&agent, &settings, 0, "default").at("status").text();
    assert!(status.contains("at most 6 at once, 2 deep"), "{status}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The cursor on /config is always where you can see it, and every value starts in one column. With the full list of
/// settings the page is taller than a terminal: the highlight used to stay on the last setting while Down scrolled it
/// away, and readings and settings put their values in two different columns.
#[test]
fn the_config_cursor_never_leaves_the_screen() {
    use ratatui::crossterm::event::KeyCode;
    let dir = std::env::temp_dir().join(format!("bla-focus-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    let agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    let settings = crate::config::Settings::default();
    let mut d = crate::picker::Dialog::panel(crate::panel::build(&agent, &settings, 0, "default").at("config"));
    let (w, h) = (100u16, 24u16);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    let mut screen = |d: &mut crate::picker::Dialog| -> Vec<String> {
        terminal.draw(|f| d.draw(f)).unwrap();
        let b = terminal.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| b[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string()).collect()
    };
    // Down: the bar of views (Change here, Set elsewhere), then the first setting.
    d.key(KeyCode::Down.into());
    d.key(KeyCode::Down.into());
    let mut seen = Vec::new();
    // Eighteen settings, `teamBudget` the latest.
    for _ in 0..18 {
        let lines = screen(&mut d);
        let at = lines.iter().position(|l| l.contains('❯'));
        assert!(at.is_some(), "the highlighted setting is on screen:\n{}", lines.join("\n"));
        seen.push(lines[at.unwrap()].clone());
        d.key(KeyCode::Down.into());
    }
    assert!(seen.last().unwrap().contains("Plain http elsewhere"), "it reached the last setting, scrolling with it: {seen:?}");
    // Past the last setting the cursor stays on it: it never rests on a line it cannot change, and never vanishes.
    d.key(KeyCode::Down.into());
    d.key(KeyCode::PageDown.into());
    let lines = screen(&mut d);
    assert!(lines.iter().any(|l| l.contains("❯ Plain http elsewhere")), "{}", lines.join("\n"));
    assert!(!lines.iter().any(|l| l.contains("Endpoint")), "the readings are a view of their own:\n{}", lines.join("\n"));
    // Tab goes straight back to the bar at the top.
    d.key(KeyCode::Tab.into());
    let lines = screen(&mut d);
    assert!(!lines.iter().any(|l| l.contains('❯')), "{}", lines.join("\n"));
    // The readings: their own view, one value column, nothing highlighted.
    let mut d2 = crate::picker::Dialog::panel(crate::panel::build(&agent, &settings, 0, "default").at("config"));
    d2.key(KeyCode::Down.into());
    d2.key(KeyCode::Right.into());
    let top = screen(&mut d2);
    let col = |needle: &str, value: &str| top.iter().find(|l| l.contains(needle)).and_then(|l| l.find(value));
    assert_eq!(col("Endpoint", "https"), col("  Model ", "m ·"), "one value column:\n{}", top.join("\n"));
    assert!(!top.iter().any(|l| l.contains('❯')), "{}", top.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `teamModels`: a list in settings.json, empty unless set, and a row in /config that reads auto or the list.
#[test]
fn team_models_is_a_setting_with_a_row_in_config() {
    let dir = std::env::temp_dir().join(format!("bla-team-models-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    let agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    assert!(crate::config::Settings::default().team_models.is_empty(), "auto unless set");
    let settings: crate::config::Settings = serde_json::from_value(json!({"teamModels": ["alias-kimi-k31-pro", "alias-code"]})).unwrap();
    assert_eq!(settings.team_models, ["alias-kimi-k31-pro", "alias-code"]);
    let shown = crate::panel::build(&agent, &settings, 0, "default").at("config").text();
    assert!(shown.lines().any(|l| l.contains("Team models") && l.contains("alias-kimi-k31-pro, alias-code")), "{shown}");
    let shown = crate::panel::build(&agent, &crate::config::Settings::default(), 0, "default").at("config").text();
    assert!(shown.lines().any(|l| l.contains("Team models") && l.trim_end().ends_with("auto")), "{shown}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One dropped connection used to end the turn, however far it had got: a 31-step review was lost to "the
/// connection broke: Peer disconnected". A request lost on the way is now sent again.
#[test]
fn a_dropped_connection_is_tried_again_not_the_end_of_the_turn() {
    let dir = temp();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let served = Arc::new(Mutex::new(0usize));
    let count = served.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let n = {
                let mut c = count.lock().unwrap();
                *c += 1;
                *c
            };
            if n == 1 {
                // Half an answer, then the line goes dead: no [DONE], no closing chunk.
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n");
                let piece = format!("data: {}\n\n", text("Half"));
                let _ = stream.write_all(format!("{:x}\r\n{piece}\r\n", piece.len()).as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Both);
                continue;
            }
            let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {}\n\ndata: [DONE]\n\n", text("Whole answer."));
            stream.write_all(out.as_bytes()).unwrap();
        }
    });
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    let mut ui = Recorder::default();
    agent.turn("hello", &mut ui).expect("the turn survives a dropped connection");
    assert_eq!(*served.lock().unwrap(), 2, "sent once more after the drop");
    assert!(ui.text.ends_with("Whole answer."), "{}", ui.text);
    assert_eq!(agent.session.messages.last().map(|m| m.content.as_str()), Some("Whole answer."), "only the whole answer is kept");
}


/// /plugins: every tab is there, the permission checks cannot be turned off, and turning an item off is written to
/// the user's settings and read back as off.
#[test]
fn the_plugins_window_and_turning_things_off() {
    let dir = std::env::temp_dir().join(format!("bla-plugins-page-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    let agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    let settings = crate::config::Settings::default();
    let page = crate::panel::plugins_page(&agent, &settings);
    let text = page.text();
    let names: Vec<&str> = page.tabs.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Packages", "Plugins", "Skills and recipes", "Agent types", "MCP servers", "Hooks"]);
    let plugins = crate::panel::plugins_page(&agent, &settings).at("Plugins").text();
    assert!(plugins.contains("permissions") && plugins.contains("always on"), "{plugins}");
    let skills = crate::panel::plugins_page(&agent, &settings).at("Skills and recipes").text();
    assert!(skills.contains("review") && skills.contains("recipe") && skills.contains("built in"), "{skills}");
    assert!(text.contains("Changes here apply to new chats") || page.notice.contains("new chats"));
    let name = format!("t-{}", crate::util::random_hex(4));
    assert!(crate::config::Settings::toggle_off("skills.disabled", &name).unwrap(), "now off");
    let read: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::config::user_settings_path()).unwrap()).unwrap();
    assert!(read["skills"]["disabled"].as_array().unwrap().iter().any(|v| v == name.as_str()));
    assert!(!crate::config::Settings::toggle_off("skills.disabled", &name).unwrap(), "and on again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// /memory is a window over the shared store: one entry each, and a last one that forgets everything. Built here on a
/// throwaway file store, never the user's own memory.
#[test]
fn the_memory_window_lists_what_is_remembered() {
    let dir = std::env::temp_dir().join(format!("bla-memory-page-{}", crate::util::random_hex(6)));
    std::fs::create_dir_all(&dir).unwrap();
    let store = crate::plugins::memory::Store::Files { dir: dir.clone(), keyring: false };
    let empty = crate::panel::memory_page(&store).text();
    assert!(empty.contains("Nothing remembered yet"), "{empty}");
    store.add("The user writes Rust").unwrap();
    let page = crate::panel::memory_page(&store);
    let text = page.text();
    assert!(text.contains("The user writes Rust") && text.contains("Forget everything"), "{text}");
    assert_eq!(page.focus, crate::picker::Focus::Body, "it opens on the first entry");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The line under the box shows this session's totals, as /usage does: what a resumed conversation already spent is
/// read back from the ledger, instead of starting again from 0.
#[test]
fn a_sessions_token_totals_come_back_with_it() {
    let id = format!("20261217-120000-{}", crate::util::random_hex(6));
    crate::stats::record_request(&id, "m", 100, 7, None);
    crate::stats::record_request(&id, "m", 150, 3, None);
    assert_eq!(crate::session_totals(&id), (250, 10));
    assert_eq!(crate::session_totals("20261217-120000-none00"), (0, 0));
}

/// The model is told which model it is, and after a switch the next request names the new one; the setting off leaves
/// the prompt as it was.
#[test]
fn the_prompt_names_the_model_answering_and_follows_a_switch() {
    let dir = temp();
    let mut agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    agent.build_system();
    assert!(agent.system_prompt().contains("You are running as the model m."), "{}", agent.system_prompt());
    agent.model = "deepseek-v4.1-flash-at-hzdr".into();
    agent.build_system();
    assert!(agent.system_prompt().contains("You are running as the model deepseek-v4.1-flash-at-hzdr."));
    assert!(!agent.system_prompt().contains("model m."), "the old name is gone");
    agent.name_model = false;
    agent.build_system();
    assert!(!agent.system_prompt().contains("You are running as the model"), "off: as before");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An alias names nothing a model would recognise: the endpoint's /models says what is behind it (`root`), and the prompt
/// says both. A long name with a root of its own reads the same way.
#[test]
fn an_alias_is_named_with_the_model_behind_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let body = json!({"data": [
                {"id": "alias-fast", "root": "openai/gpt-oss-120b", "max_model_len": 131072},
                {"id": "openai/gpt-oss-120b", "root": "openai/gpt-oss-120b"},
                {"id": "DeepSeek V4.1 Flash 1214 - fast", "root": "/p/scratch/models/DeepSeek-V4.1-Flash-1214/"}
            ]})
            .to_string();
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    let dir = temp();
    let mut agent = agent(&address, &dir, permissions::Mode::Default);
    agent.model = "alias-fast".into();
    agent.build_system();
    assert!(agent.system_prompt().contains("You are running as the model alias-fast, which is openai/gpt-oss-120b."), "{}", agent.system_prompt());
    // A name that is the model itself is not said twice.
    agent.model = "openai/gpt-oss-120b".into();
    agent.build_system();
    assert!(agent.system_prompt().contains("You are running as the model openai/gpt-oss-120b. "), "{}", agent.system_prompt());
    // A root that is a path on the server: only the model's own name, not where it sits.
    agent.model = "DeepSeek V4.1 Flash 1214 - fast".into();
    agent.build_system();
    assert!(agent.system_prompt().contains("which is DeepSeek-V4.1-Flash-1214."), "{}", agent.system_prompt());
    assert!(!agent.system_prompt().contains("/p/scratch"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chat begun with a command is called by what was typed, not by the briefing the command made of it.
#[test]
fn a_chat_begun_with_a_command_is_named_by_it() {
    let dir = temp();
    let mut agent = agent("http://127.0.0.1:9", &dir, permissions::Mode::Default);
    crate::name_by_command(&mut agent, "swarm", "fix the parser");
    agent.session.push(crate::llm::Message::user("Use swarm:\n\nbriefing…"));
    assert_eq!(agent.session.title(), "/swarm fix the parser");
    // Later commands do not rename it.
    crate::name_by_command(&mut agent, "review", "x");
    assert_eq!(agent.session.title(), "/swarm fix the parser");
    let _ = std::fs::remove_dir_all(&dir);
}
