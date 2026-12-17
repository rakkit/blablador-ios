//! A newer release: checked once at launch on GitHub's `releases/latest`, shown as a line at the top of the window
//! with the release's tagline — its `name` without the version, such as "Your potato now texts back!".

use eframe::egui;
use std::sync::{Arc, Mutex};

const LATEST: &str = "https://api.github.com/repos/surak/blablador-ios/releases/latest";

#[derive(Clone, Debug, PartialEq)]
pub struct Available {
    pub version: String,
    pub tagline: String,
    pub url: String,
}

/// The release name without its leading version ("3.22.0 — Hi" → "Hi"); empty when only the version is left.
pub fn tagline(name: &str, version: &str) -> String {
    let name = name.trim();
    let rest = name.strip_prefix(['v', 'V']).unwrap_or(name);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').len();
    let rest = if digits > 0 && rest[..digits].chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let after = &rest[digits..];
        let mut stripped = None;
        for sep in [" — ", " – ", " · ", ": ", " - "] {
            if let Some(s) = after.strip_prefix(sep) {
                stripped = Some(s);
                break;
            }
        }
        match stripped {
            Some(s) => s,
            None if after.trim().is_empty() => "",
            None => name,
        }
    } else {
        name
    };
    let rest = rest.trim();
    let version = version.trim().trim_start_matches(['v', 'V']);
    if rest.is_empty() || rest.trim_start_matches(['v', 'V']) == version {
        String::new()
    } else {
        rest.to_string()
    }
}

/// Whether `latest` (a tag like "v3.22.0") is newer than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(latest) > parts(current)
}

#[derive(Default)]
pub struct Update {
    pub found: Arc<Mutex<Option<Available>>>,
    pub dismissed: bool,
}

impl Update {
    pub fn check(&self, runtime: &tokio::runtime::Runtime, ctx: &egui::Context) {
        let (found, ctx) = (self.found.clone(), ctx.clone());
        runtime.spawn(async move {
            let client = reqwest::Client::new();
            let Ok(response) = client.get(LATEST).header("User-Agent", "Blablador-desktop").header("Accept", "application/vnd.github+json").send().await else { return };
            let Ok(release) = response.json::<serde_json::Value>().await else { return };
            let tag = release["tag_name"].as_str().unwrap_or_default();
            if tag.is_empty() || !is_newer(tag, env!("CARGO_PKG_VERSION")) {
                return;
            }
            let version = tag.trim_start_matches(['v', 'V']).to_string();
            let tagline = tagline(release["name"].as_str().unwrap_or_default(), &version);
            let url = release["html_url"].as_str().unwrap_or(crate::audit::RELEASES).to_string();
            *found.lock().unwrap() = Some(Available { version, tagline, url });
            ctx.request_repaint();
        });
    }

    /// "Blablador 3.22.0 — Your potato now texts back!"
    pub fn text(a: &Available) -> String {
        if a.tagline.is_empty() {
            format!("Blablador {} is available", a.version)
        } else {
            format!("Blablador {} — {}", a.version, a.tagline)
        }
    }

    /// The banner at the top of the window, until dismissed.
    pub fn banner(&mut self, ui: &mut egui::Ui) {
        if self.dismissed {
            return;
        }
        let Some(a) = self.found.lock().unwrap().clone() else { return };
        egui::Panel::top("update").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(Self::text(&a));
                ui.hyperlink_to("Download", &a.url);
                if ui.small_button("✕").on_hover_text("Hide").clicked() {
                    self.dismissed = true;
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taglines() {
        assert_eq!(tagline("3.22.0 — Your potato now texts back!", "3.22.0"), "Your potato now texts back!");
        assert_eq!(tagline("v3.22.0: Hi there", "3.22.0"), "Hi there");
        assert_eq!(tagline("3.21.10", "3.21.10"), "");
        assert_eq!(tagline("v3.21.10", "3.21.10"), "");
        assert_eq!(tagline("3.22.0 - Faster", "3.22.0"), "Faster");
        assert_eq!(tagline("Potatoes everywhere", "3.22.0"), "Potatoes everywhere");
        assert_eq!(tagline("", "3.22.0"), "");
    }

    #[test]
    fn newer() {
        assert!(is_newer("v3.22.0", "3.21.10"));
        assert!(is_newer("3.21.11", "3.21.10"));
        assert!(!is_newer("v3.21.10", "3.21.10"));
        assert!(!is_newer("3.9.0", "3.21.10"));
    }
}
