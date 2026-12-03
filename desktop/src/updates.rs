use crate::i18n::{Language, Text};
use semver::Version;
use serde::Deserialize;
use std::time::Duration;

pub const DOWNLOADS: &str = "https://github.com/eamonliu/crosspoint-reader-mcp/releases";
const API: &str = "https://api.github.com/repos/eamonliu/crosspoint-reader-mcp/releases/latest";

#[derive(Clone, PartialEq, Eq)]
pub enum Update {
    Idle,
    Checking,
    Current,
    Available(Version),
    Unavailable,
}

impl Update {
    pub fn title(&self, language: Language) -> String {
        let text = match self {
            Self::Idle => Text::UpdateCheck,
            Self::Checking => Text::UpdateChecking,
            Self::Current => Text::UpdateCurrent,
            Self::Available(version) => {
                return (language.phrases().update_available)(version);
            }
            Self::Unavailable => Text::UpdateUnavailable,
        };
        text.in_language(language).to_owned()
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

async fn latest() -> Option<Version> {
    let client = reqwest::Client::builder()
        .use_native_tls()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .user_agent(concat!(
            "CrossPoint-Reader-Tray/",
            env!("CARGO_PKG_VERSION")
        ))
        .build()
        .ok()?;
    let mut response = client
        .get(API)
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let release: Release = serde_json::from_slice(&bytes).ok()?;
    let tag = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    let version = Version::parse(tag).ok()?;
    (!release.draft && !release.prerelease && version.pre.is_empty()).then_some(version)
}

pub async fn check() -> Update {
    let Some(latest) = latest().await else {
        return Update::Unavailable;
    };
    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("package version");
    if latest > current {
        Update::Available(latest)
    } else {
        Update::Current
    }
}
