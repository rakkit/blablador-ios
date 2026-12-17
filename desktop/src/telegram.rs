//! Telegram in Settings: bla answering in a Telegram chat (`bla serve --telegram`), set up without a terminal.
//! Everything is done by bla's JSON mode — `bla telegram detect|setup|off|give-back --json` — in a background
//! thread, with the app's key and endpoint in `BLABLADOR_API_KEY`/`BLABLADOR_ENDPOINT` as the audit has them. A new
//! bot's token goes to bla in `BLA_TELEGRAM_NEW_TOKEN`, never on its command line. Pairing the owner shows the
//! `t.me/<bot>?start=<code>` link as a QR code, to scan with the phone, and as a link.

use crate::api::Api;
use eframe::egui;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub const BOT_FATHER: &str = "https://t.me/BotFather";

/// What `bla telegram detect --json` says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detected {
    pub bot: Option<String>,
    pub hermes_bot: Option<String>,
    pub running: bool,
    pub taken_from_hermes: bool,
}

/// One line of `setup`/`off`/`give-back`.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Pair { bot: String, link: String },
    Done { bot: Option<String>, link: Option<String> },
    Error(String),
}

pub fn parse_detect(text: &str) -> Option<Detected> {
    let line = text.lines().rev().find(|l| l.trim_start().starts_with('{'))?;
    let v: Value = serde_json::from_str(line).ok()?;
    let name = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(|s| s.trim_start_matches('@').to_string());
    Some(Detected { bot: name("bot"), hermes_bot: name("hermes_bot"), running: v["running"].as_bool().unwrap_or(false), taken_from_hermes: v["taken_from_hermes"].as_bool().unwrap_or(false) })
}

pub fn parse_line(line: &str) -> Option<Line> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let s = |k: &str| v[k].as_str().map(|s| s.trim_start_matches('@').to_string());
    match v["event"].as_str()? {
        "pair" => Some(Line::Pair { bot: s("bot").unwrap_or_default(), link: v["link"].as_str()?.to_string() }),
        "done" => Some(Line::Done { bot: s("bot"), link: v["link"].as_str().map(str::to_string) }),
        "error" => Some(Line::Error(v["message"].as_str().unwrap_or("bla could not do it").to_string())),
        _ => None,
    }
}

/// What the Telegram section shows.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Asking bla what there is.
    Checking,
    Known(Detected),
    /// No bla here: the message says where to get it.
    Missing(String),
    /// setup/off/give-back running.
    Working(String),
    /// Scan or open this link to pair the owner (setup waits up to five minutes).
    Pairing { bot: String, link: String },
    Connected { bot: String, link: String },
    Failed(String),
}

#[derive(Default)]
pub struct Telegram {
    state: Arc<Mutex<Option<State>>>,
    /// The new bot's token, typed or pasted from BotFather.
    token: String,
    making_bot: bool,
    /// The pairing QR, and the link it was drawn for.
    qr: Option<(String, egui::TextureHandle)>,
}

fn command(api: &Api, args: &[&str]) -> Result<Command, String> {
    let bla = crate::audit::find_bla().ok_or_else(|| format!("Telegram is run by bla, the command line, and it isn't installed here. Download it from {}.", crate::audit::RELEASES))?;
    let mut cmd = Command::new(bla);
    cmd.arg("telegram").args(args).arg("--json").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if !api.key.is_empty() {
        cmd.env("BLABLADOR_API_KEY", &api.key);
    }
    if !api.endpoint.is_empty() {
        cmd.env("BLABLADOR_ENDPOINT", &api.endpoint);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    Ok(cmd)
}

impl Telegram {
    fn set(&self, state: State) {
        *self.state.lock().unwrap() = Some(state);
    }

    /// Asks bla what is set up, in the background.
    pub fn refresh(&mut self, ctx: &egui::Context, api: &Api) {
        let mut cmd = match command(api, &["detect"]) {
            Ok(c) => c,
            Err(e) => return self.set(State::Missing(e)),
        };
        self.set(State::Checking);
        let (shared, ctx) = (self.state.clone(), ctx.clone());
        std::thread::spawn(move || {
            let state = match cmd.output() {
                Ok(out) => match parse_detect(&String::from_utf8_lossy(&out.stdout)) {
                    Some(d) => State::Known(d),
                    None => State::Missing(format!("this bla can't set up Telegram; install a newer one from {}.", crate::audit::RELEASES)),
                },
                Err(e) => State::Failed(format!("could not start bla: {e}")),
            };
            *shared.lock().unwrap() = Some(state);
            ctx.request_repaint();
        });
    }

    /// setup, off or give-back, following its lines; `token` is a new bot's, passed in the environment.
    fn run(&mut self, ctx: &egui::Context, api: &Api, args: &[&str], token: Option<String>, doing: &str) {
        let mut cmd = match command(api, args) {
            Ok(c) => c,
            Err(e) => return self.set(State::Missing(e)),
        };
        cmd.env_remove("BLA_TELEGRAM_NEW_TOKEN");
        if let Some(t) = token {
            cmd.env("BLA_TELEGRAM_NEW_TOKEN", t);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return self.set(State::Failed(format!("could not start bla: {e}"))),
        };
        self.set(State::Working(doing.to_string()));
        let (shared, ctx, api) = (self.state.clone(), ctx.clone(), api.clone());
        let stderr = child.stderr.take();
        let stdout = child.stdout.take();
        std::thread::spawn(move || {
            let tail = std::thread::spawn(move || {
                let mut last = String::new();
                if let Some(err) = stderr {
                    for line in BufReader::new(err).lines().map_while(Result::ok) {
                        if !line.trim().is_empty() {
                            last = line;
                        }
                    }
                }
                last
            });
            let mut ended = None;
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    match parse_line(&line) {
                        Some(Line::Pair { bot, link }) => *shared.lock().unwrap() = Some(State::Pairing { bot, link }),
                        Some(Line::Done { bot: Some(bot), link }) => {
                            let link = link.unwrap_or_else(|| format!("https://t.me/{bot}"));
                            ended = Some(State::Connected { bot, link });
                        }
                        Some(Line::Done { .. }) => ended = Some(State::Checking),
                        Some(Line::Error(m)) => ended = Some(State::Failed(m)),
                        None => continue,
                    }
                    ctx.request_repaint();
                }
            }
            let _ = child.wait();
            let tail = tail.join().unwrap_or_default();
            let state = ended.unwrap_or_else(|| State::Failed(if tail.is_empty() { "bla stopped without an answer".into() } else { tail }));
            let again = state == State::Checking;
            *shared.lock().unwrap() = Some(state);
            ctx.request_repaint();
            // Turned off or given back: what is there now.
            if again {
                if let Ok(mut cmd) = command(&api, &["detect"]) {
                    let state = cmd.output().ok().and_then(|o| parse_detect(&String::from_utf8_lossy(&o.stdout))).map(State::Known);
                    *shared.lock().unwrap() = Some(state.unwrap_or(State::Failed("bla said nothing".into())));
                    ctx.request_repaint();
                }
            }
        });
    }

    fn qr_texture(&mut self, ctx: &egui::Context, link: &str) -> Option<egui::TextureHandle> {
        if let Some((l, t)) = &self.qr {
            if l == link {
                return Some(t.clone());
            }
        }
        let image = qr_image(link)?;
        let texture = ctx.load_texture("telegram-qr", image, egui::TextureOptions::NEAREST);
        self.qr = Some((link.to_string(), texture.clone()));
        Some(texture)
    }

    /// The Telegram section of Settings.
    pub fn ui(&mut self, ui: &mut egui::Ui, api: &Api) {
        let ctx = ui.ctx().clone();
        let state = self.state.lock().unwrap().clone();
        let Some(state) = state else {
            self.refresh(&ctx, api);
            return;
        };
        ui.weak("Chat with Blablador from your phone: bla answers in a Telegram chat of your own.");
        match state {
            State::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Looking for your bot…");
                });
            }
            State::Working(what) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(what);
                });
            }
            State::Missing(message) => {
                ui.label(message);
            }
            State::Failed(message) => {
                ui.colored_label(ui.visuals().warn_fg_color, message);
                if ui.button("Try again").clicked() {
                    self.refresh(&ctx, api);
                }
            }
            State::Pairing { bot, link } => {
                ui.label(format!("Scan this with your phone, or open the link, and press Start in the chat with @{bot}:"));
                if let Some(t) = self.qr_texture(&ctx, &link) {
                    ui.add(egui::Image::new(&t).fit_to_exact_size(egui::vec2(180.0, 180.0)));
                }
                ui.hyperlink_to(&link, &link);
                ui.horizontal(|ui| {
                    if ui.button("Open in Telegram").clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(&link));
                    }
                    ui.spinner();
                    ui.weak("waiting up to five minutes");
                });
            }
            State::Connected { bot, link } => {
                ui.label(format!("Connected — chat with @{bot}"));
                ui.horizontal(|ui| {
                    if ui.button("Open in Telegram").clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(&link));
                    }
                    if ui.button("Done").clicked() {
                        self.refresh(&ctx, api);
                    }
                });
            }
            State::Known(d) => match d.bot.clone() {
                Some(bot) => {
                    ui.label(format!("@{bot} — {}", if d.running { "running" } else { "stopped" }));
                    ui.horizontal(|ui| {
                        if ui.button("Open in Telegram").clicked() {
                            ctx.open_url(egui::OpenUrl::new_tab(format!("https://t.me/{bot}")));
                        }
                        if !d.running && ui.button("Turn on").clicked() {
                            self.run(&ctx, api, &["setup"], None, "Starting the bot…");
                        }
                        if d.running && ui.button("Turn off").clicked() {
                            self.run(&ctx, api, &["off"], None, "Turning the bot off…");
                        }
                        if d.taken_from_hermes && ui.button("Give back to Hermes").clicked() {
                            self.run(&ctx, api, &["give-back"], None, "Giving the bot back to Hermes…");
                        }
                    });
                }
                None => {
                    if let Some(hermes) = &d.hermes_bot {
                        if ui.button(format!("Take over @{hermes} from Hermes")).clicked() {
                            self.run(&ctx, api, &["setup", "--from-hermes"], None, "Taking the bot over…");
                        }
                    }
                    if !self.making_bot {
                        if ui.button("Make a new bot").clicked() {
                            self.making_bot = true;
                            ctx.open_url(egui::OpenUrl::new_tab(BOT_FATHER));
                        }
                    } else {
                        ui.label("In Telegram, BotFather opened: send /newbot, pick a name, then paste the token it gives you here.");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.token).password(true).hint_text("bot token").desired_width(240.0));
                            let token = self.token.trim().to_string();
                            if ui.add_enabled(!token.is_empty(), egui::Button::new("Connect")).clicked() {
                                self.token.clear();
                                self.making_bot = false;
                                self.run(&ctx, api, &["setup"], Some(token), "Connecting the bot…");
                            }
                            if ui.button("Cancel").clicked() {
                                self.making_bot = false;
                                self.token.clear();
                            }
                        });
                        ui.hyperlink_to("Open BotFather", BOT_FATHER);
                    }
                }
            },
        }
    }
}

/// The link as a black-on-white QR code with a quiet zone, four pixels a module.
pub fn qr_image(link: &str) -> Option<egui::ColorImage> {
    let code = qrcode::QrCode::new(link.as_bytes()).ok()?;
    let (width, colors) = (code.width(), code.to_colors());
    let (scale, quiet) = (4usize, 4usize);
    let side = (width + 2 * quiet) * scale;
    let mut pixels = vec![egui::Color32::WHITE; side * side];
    for (i, c) in colors.iter().enumerate() {
        if *c == qrcode::Color::Dark {
            let (mx, my) = (i % width + quiet, i / width + quiet);
            for y in my * scale..(my + 1) * scale {
                for x in mx * scale..(mx + 1) * scale {
                    pixels[y * side + x] = egui::Color32::BLACK;
                }
            }
        }
    }
    Some(egui::ColorImage::new([side, side], pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_detect() {
        let d = parse_detect("{\"bot\":\"potato_bot\",\"hermes_bot\":null,\"running\":true,\"taken_from_hermes\":false}\n").unwrap();
        assert_eq!(d, Detected { bot: Some("potato_bot".into()), hermes_bot: None, running: true, taken_from_hermes: false });
        assert_eq!(parse_detect("not json"), None);
    }

    #[test]
    fn reads_setup_lines() {
        assert_eq!(parse_line(r#"{"event":"pair","bot":"b","link":"https://t.me/b?start=x"}"#), Some(Line::Pair { bot: "b".into(), link: "https://t.me/b?start=x".into() }));
        assert_eq!(parse_line(r#"{"event":"done","bot":"b","link":"https://t.me/b"}"#), Some(Line::Done { bot: Some("b".into()), link: Some("https://t.me/b".into()) }));
        assert_eq!(parse_line(r#"{"event":"done"}"#), Some(Line::Done { bot: None, link: None }));
        assert_eq!(parse_line(r#"{"event":"error","message":"bad token"}"#), Some(Line::Error("bad token".into())));
        assert_eq!(parse_line("Starting…"), None);
    }

    #[test]
    fn draws_a_qr_code() {
        let image = qr_image("https://t.me/potato_bot?start=abc123").unwrap();
        assert_eq!(image.resolution()[0], image.resolution()[1]);
        assert!(image.pixels().iter().any(|p| *p == egui::Color32::BLACK));
    }
}
