//! The loop a user hit, end to end: a conversation resumed with a broken mailbox mark was handed all of its old
//! mail on every turn, and each delivery started another turn. A real `bla` against a fake model on 127.0.0.1, in a
//! `BLA_HOME` of its own: nothing here reaches the network or the user's own `~/.bla`.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// A model server that answers every chat request with "ok" and keeps what each one asked.
fn fake_model() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut first, mut length) = (String::new(), 0usize);
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            if first.starts_with("GET") {
                let body = json!({"object": "list", "data": [{"id": "fake-model", "object": "model"}]}).to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                continue;
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            log.lock().unwrap().push(String::from_utf8_lossy(&body).into_owned());
            let reply = json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]});
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {reply}\n\ndata: [DONE]\n\n");
        }
    });
    (address, seen)
}

/// One run of bla in `home`, as `bla --json ARGS…`. Returns what it printed.
fn bla(home: &Path, work: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_bla"))
        .arg("--json")
        .args(args)
        .current_dir(work)
        .env("BLA_HOME", home)
        .env("BLABLADOR_API_KEY", "test-not-a-key")
        .env("BLA_NO_UPDATE_CHECK", "1")
        .env_remove("BLA_AGENT")
        .env_remove("BLA_ROOT")
        .env_remove("BLA_PROJECT")
        .stdin(Stdio::null())
        .output()
        .expect("bla runs");
    assert!(out.status.success(), "bla {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bla-it-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn old_mail_in(requests: &[String]) -> usize {
    requests.iter().map(|r| r.matches("OLD MESSAGE").count()).sum()
}

#[test]
fn a_resumed_conversation_is_not_fed_its_old_mail() {
    let (address, seen) = fake_model();
    let (home, work) = (temp("home"), temp("work"));
    std::fs::write(
        home.join("settings.json"),
        json!({"endpoint": address, "allowInsecureHttp": true, "model": "fake-model",
               "plugins": {"disabled": ["web", "blablador", "mcp", "proof", "memory"]}})
        .to_string(),
    )
    .unwrap();

    // A conversation, so there is a mailbox to break.
    let first = bla(&home, &work, &["-y", "hello"]);
    let session = first
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "session")
        .and_then(|v| v["id"].as_str().map(String::from))
        .expect("bla says which session it is");
    assert_eq!(seen.lock().unwrap().len(), 1, "the isolation holds: the fake model got the first request");
    let agent_dir = home.join("agents").join(&session);
    assert!(agent_dir.is_dir(), "the conversation is recorded under its session id");

    // Three messages already read, and a read mark broken the way the user's was: an older bla's mark with no line
    // ending, the next one joined to it into a number past the end of the mailbox, then the real marks.
    let mut mailbox = String::new();
    for n in 1..=3 {
        mailbox.push_str(&json!({"from": "someone", "from_name": "an old sender", "text": format!("OLD MESSAGE {n}"), "at": 0}).to_string());
        mailbox.push('\n');
    }
    std::fs::write(agent_dir.join("inbox.jsonl"), &mailbox).unwrap();
    let end = mailbox.len();
    std::fs::write(agent_dir.join("inbox.read"), format!("{}{end}\n{end}\n{end}\n", end / 2)).unwrap();

    // Resumed twice: neither run hands the model any of it.
    let before = seen.lock().unwrap().len();
    bla(&home, &work, &["-r", &session, "next"]);
    bla(&home, &work, &["-r", &session, "and again"]);
    let requests: Vec<String> = seen.lock().unwrap()[before..].to_vec();
    assert_eq!(requests.len(), 2, "one request a run, no turn started by old mail");
    assert_eq!(old_mail_in(&requests), 0, "old mail came back: {requests:?}");

    // New mail still arrives, once.
    let mut file = std::fs::OpenOptions::new().append(true).open(agent_dir.join("inbox.jsonl")).unwrap();
    writeln!(file, "{}", json!({"from": "someone", "from_name": "a new sender", "text": "A NEW MESSAGE", "at": 0})).unwrap();
    drop(file);
    let before = seen.lock().unwrap().len();
    bla(&home, &work, &["-r", &session, "anything new?"]);
    bla(&home, &work, &["-r", &session, "and now?"]);
    let requests: Vec<String> = seen.lock().unwrap()[before..].to_vec();
    assert!(requests[0].contains("A NEW MESSAGE"), "the new message is delivered");
    let last_user = |r: &str| {
        let v: Value = serde_json::from_str(r).unwrap();
        v["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user").last().cloned().unwrap_or_default().to_string()
    };
    assert!(!last_user(&requests[1]).contains("A NEW MESSAGE"), "and not a second time");
    assert_eq!(old_mail_in(&requests), 0);

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&work);
}
