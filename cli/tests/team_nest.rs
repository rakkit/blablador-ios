//! A team with one sub-team, end to end: a real `bla __team run` starts a real sub-team process, whose worker talks to a
//! fake model on 127.0.0.1, in a `BLA_HOME` of its own and a git repository made for the test. Nothing here reaches the
//! network, the user's own `~/.bla`, or a key.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A model server that answers every chat request with "ok" — after a minute for a request that says SLOW; with a call
/// to `write` first, for a request that says WRITE and has no tool result yet — and keeps what each one asked. Each connection on its own thread, so a slow answer holds up nobody else.
fn fake_model() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0usize);
                if reader.read_line(&mut first).is_err() {
                    return;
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
                    return;
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let text = String::from_utf8_lossy(&body).into_owned();
                let slow = text.contains("SLOW");
                log.lock().unwrap().push(text.clone());
                if slow {
                    std::thread::sleep(Duration::from_secs(60));
                }
                let wrote = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["messages"].as_array().cloned()).unwrap_or_default().iter().any(|m| m["role"] == "tool");
                let reply = if text.contains("WRITE") && !wrote {
                    let call = json!({"path": "found.txt", "content": "the parser drops the last token\n"}).to_string();
                    json!({"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "write", "arguments": call}}]}, "finish_reason": "tool_calls"}]})
                } else {
                    json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]})
                };
                // What it cost, as the gateway reports it: what bla counts a request by.
                let usage = json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 2}});
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {reply}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
            });
        }
    });
    (address, seen)
}

/// A folder of its own. Numbered as well as timed: the tests start together, and the clock can give two the same time.
fn temp(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("bla-it-{name}-{}-{n}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A `BLA_HOME` that talks to the fake model only, and a repository with one commit.
fn setup(address: &str) -> (PathBuf, PathBuf) {
    let (home, work) = (temp("nest-home"), temp("nest-work"));
    std::fs::write(
        home.join("settings.json"),
        json!({"endpoint": address, "allowInsecureHttp": true, "model": "fake-model",
               "plugins": {"disabled": ["web", "blablador", "mcp", "proof", "memory"]}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(work.join("parser.txt"), "tokens\n").unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "init"]);
    git(&work, &["config", "user.name", "t"]);
    git(&work, &["config", "user.email", "t@t"]);
    (home, work)
}

/// The root team: strict, one unit done by a strict sub-team whose one worker reads and reports.
fn root_plan(work: &Path, inner_goal: &str) -> Value {
    json!({
        "task": "Fix the parser. Check with `make lint`.",
        "units": [{"id": "sub", "goal": "Review the parser.", "recipe": "inner", "check": "none", "fixed": true, "kind": "worker", "status": "pending"}],
        "model": "fake-model",
        "cwd": work,
        "budget": 100,
        "depth": 1,
        "spec": {"planner": false, "on_fail": "stop"},
        "recipes": {"inner": {
            "name": "inner", "brief": "Review what you are given.", "budget": 30,
            "team": {"planner": false},
            "units": [{"id": "w", "goal": inner_goal, "check": "none", "fixed": true, "kind": "worker", "status": "pending"}]
        }}
    })
}

/// `bla __team run DIR`, as `/swarm` starts it, in the test's own home.
fn start(home: &Path, work: &Path, dir: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_bla"))
        .args(["__team", "run"])
        .arg(dir)
        .current_dir(work)
        .env("BLA_HOME", home)
        .env("BLABLADOR_API_KEY", "test-not-a-key")
        .env("BLABLADOR_NO_KEYRING", "1")
        .env("BLA_NO_UPDATE_CHECK", "1")
        .env_remove("BLA_AGENT")
        .env_remove("BLA_ROOT")
        .env_remove("BLA_PROJECT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("bla runs")
}

fn wait(child: &mut Child, most: Duration, what: &str, dir: &Path) {
    let started = Instant::now();
    while started.elapsed() < most {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    panic!("{what} did not end in {most:?}; its events: {}", std::fs::read_to_string(dir.join("events")).unwrap_or_default());
}

fn plan(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join("plan.json")).unwrap()).unwrap()
}

fn sub_teams(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join("teams")).map(|e| e.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

#[test]
fn a_team_with_one_sub_team_runs_end_to_end() {
    if cfg!(windows) {
        return;
    }
    let (address, seen) = fake_model();
    let (home, work) = setup(&address);
    let dir = home.join("work").join("team").join("nest-e2e");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plan.json"), root_plan(&work, "WRITE what you find in parser.txt to found.txt.").to_string()).unwrap();

    let mut team = start(&home, &work, &dir);
    wait(&mut team, Duration::from_secs(240), "the team", &dir);

    let root = plan(&dir);
    assert_eq!(root["finished"], true, "{root:#}");
    let unit = &root["units"][0];
    assert_eq!(unit["status"], "done", "the unit the sub-team did passed its check: {root:#}");
    // Its handoff is the sub-team's summary — bla's, for a team with no planner, with its worker's answer — quoted, as
    // its claims: its plan is in a folder its workers can write.
    let handoff = unit["handoff"].as_str().unwrap();
    assert!(handoff.starts_with("The sub-team running inner reported this, quoted"), "{handoff}");
    assert!(handoff.contains("\n> Every unit ended.") && handoff.contains("w (done): ok"), "{handoff}");

    // Its folder: inside the parent's, named for its unit with a random suffix, the spec written once beside its plan.
    let subs = sub_teams(&dir);
    assert_eq!(subs.len(), 1, "{subs:?}");
    let sub_dir = &subs[0];
    assert_eq!(unit["sub_team"].as_str().map(PathBuf::from).as_ref(), Some(sub_dir));
    let name = sub_dir.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("sub-") && name.len() > "sub-".len() + 8, "{name}");
    assert!(sub_dir.join("spec.json").is_file());
    let sub = plan(sub_dir);
    assert_eq!(sub["finished"], true);
    assert_eq!(sub["stop_cause"], "finished");
    assert_eq!((sub["depth"].as_u64(), sub["budget"].as_u64(), sub["parent_unit"].as_str()), (Some(2), Some(30), Some("sub")));
    assert_eq!(sub["reply_to"].as_str().map(PathBuf::from).as_ref(), Some(&dir), "its summary went to its parent");
    assert_eq!(sub["task"], "Review the parser.", "its task is the unit's goal");
    let approvals: Vec<String> = serde_json::from_value(sub["approvals"].clone()).unwrap();
    assert!(approvals.iter().any(|a| a.contains("`make lint`")) && !approvals.iter().any(|a| a == "Review the parser."), "the root's words: {approvals:?}");
    assert_eq!(sub["units"][0]["status"], "done");

    // Git: its base and branch were its unit's worktree and branch; the parent merged the unit into the team's branch,
    // and every worktree is gone again.
    let branch = sub["branch"].as_str().unwrap();
    assert!(branch.starts_with("swarm/nest-e2e-sub-"), "{branch}");
    assert!(sub["base"].as_str().unwrap().contains("/worktrees/sub-"), "{sub:#}");
    assert_eq!(root["branch"], "swarm/nest-e2e");
    // The sub-team's worker wrote a file in its own worktree; the sub-team merged it into the unit's, and the parent
    // merged the unit's into the team's branch.
    assert_eq!(git(&work, &["show", "swarm/nest-e2e:found.txt"]), "the parser drops the last token", "the work reached the team's branch");
    let log = git(&work, &["log", "--oneline", "swarm/nest-e2e"]);
    assert!(log.contains("merge sub") && log.contains("merge w"), "{log}");
    assert!(!work.join("found.txt").exists(), "the user's own checkout is untouched");
    let trees = git(&work, &["worktree", "list"]);
    assert_eq!(trees.lines().count(), 1, "only the user's checkout is left: {trees}");

    // The budget: what the sub-team spent counts as the parent's, once it ended — never less than its plan says, nor than
    // the registry recorded for its agents.
    let spent = sub["spent"].as_u64().unwrap();
    assert!(spent >= 1 && unit["sub_spent"].as_u64() >= Some(spent) && root["spent"].as_u64().unwrap() >= spent, "{root:#}");
    // Leases: one taken per attempt on the model, every one given back.
    let leases = dir.join("leases").join("fake-model");
    assert!(leases.is_dir() && std::fs::read_dir(&leases).unwrap().count() == 0, "a lease left behind in {}", leases.display());
    assert!(!seen.lock().unwrap().is_empty(), "the worker asked the fake model");
    // Not a team of the conversation's: no owner file, so the exit question and `kill_mine` count only the root.
    assert!(!sub_dir.join("owner").exists());

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&work);
}

/// The user stops the root while its sub-team's worker waits on a slow model: the stop reaches the sub-team, which ends
/// with bla's one line, and the root's unit is dropped, not failed.
#[test]
fn a_stop_reaches_the_sub_team() {
    if cfg!(windows) {
        return;
    }
    let (address, _) = fake_model();
    let (home, work) = setup(&address);
    let dir = home.join("work").join("team").join("nest-stop");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plan.json"), root_plan(&work, "SLOW: read parser.txt.").to_string()).unwrap();

    let mut team = start(&home, &work, &dir);
    // Until the sub-team's worker is at work.
    let started = Instant::now();
    loop {
        let running = sub_teams(&dir).first().filter(|d| d.join("plan.json").is_file()).is_some_and(|d| plan(d)["units"][0]["status"] == "running");
        if running {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "the sub-team's worker never started");
        std::thread::sleep(Duration::from_millis(200));
    }
    std::fs::write(dir.join("stop"), "").unwrap();
    wait(&mut team, Duration::from_secs(60), "the stopped team", &dir);

    let root = plan(&dir);
    assert_eq!((root["finished"].as_bool(), root["stop_cause"].as_str()), (Some(true), Some("user")), "{root:#}");
    assert_eq!(root["units"][0]["status"], "dropped", "stopped, not failed: {root:#}");
    assert!(root["summary"].as_str().unwrap().starts_with("The user stopped the team."));
    let sub = plan(&sub_teams(&dir)[0]);
    assert_eq!((sub["finished"].as_bool(), sub["stop_cause"].as_str()), (Some(true), Some("parent")), "{sub:#}");
    assert!(sub["summary"].as_str().unwrap().starts_with("The team this one works for stopped."), "{sub:#}");
    assert_eq!(sub["units"][0]["status"], "dropped");

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&work);
}
