use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Language {
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "it")]
    Italian,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "ko")]
    Korean,
    #[default]
    #[serde(rename = "en", other)]
    English,
}

impl Language {
    pub const ALL: [Self; 8] = [
        Self::English,
        Self::SimplifiedChinese,
        Self::French,
        Self::German,
        Self::Italian,
        Self::Spanish,
        Self::Japanese,
        Self::Korean,
    ];

    pub const fn menu_option(self) -> (&'static str, &'static str) {
        match self {
            Self::English => ("language-en", "English"),
            Self::SimplifiedChinese => ("language-zh-cn", "简体中文"),
            Self::French => ("language-fr", "Français"),
            Self::German => ("language-de", "Deutsch"),
            Self::Italian => ("language-it", "Italiano"),
            Self::Spanish => ("language-es", "Español"),
            Self::Japanese => ("language-ja", "日本語"),
            Self::Korean => ("language-ko", "한국어"),
        }
    }

    pub fn from_menu_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| language.menu_option().0 == id)
    }

    pub const fn phrases(self) -> &'static Phrases {
        match self {
            Self::English => &en::PHRASES,
            Self::SimplifiedChinese => &zh_cn::PHRASES,
            Self::French => &fr::PHRASES,
            Self::German => &de::PHRASES,
            Self::Italian => &it::PHRASES,
            Self::Spanish => &es::PHRASES,
            Self::Japanese => &ja::PHRASES,
            Self::Korean => &ko::PHRASES,
        }
    }
}

pub struct Phrases {
    pub client: fn(usize) -> String,
    pub operations: fn(usize) -> String,
    pub ai_stale: fn(usize) -> String,
    pub ai_connected: fn(usize) -> String,
    pub ai_mixed: fn(usize, usize) -> String,
    pub last_seen: fn(&str, &str) -> String,
    pub last_checked: fn(&str) -> String,
    pub recent: fn(&str, &str) -> String,
    pub diagnostic: fn(&Diagnostics<'_>) -> String,
    pub reader: fn(&str) -> String,
    pub readers_found: fn(u8) -> String,
    pub progress: fn(&str, f64, f64) -> String,
    pub current_address: fn(&str) -> String,
    pub confirm_address: fn(&str) -> String,
    pub stdio_config: fn(&str, &str) -> String,
    pub update_available: fn(&semver::Version) -> String,
}

pub struct Diagnostics<'a> {
    pub version: &'a str,
    pub platform: &'a str,
    pub arch: &'a str,
    pub connected: usize,
    pub stale: usize,
    pub phase: &'a str,
    pub error: &'a str,
    pub time: &'a str,
}

macro_rules! diagnostic {
    ($pattern:literal, $data:expr) => {
        format!(
            $pattern,
            version = $data.version,
            platform = $data.platform,
            arch = $data.arch,
            connected = $data.connected,
            stale = $data.stale,
            phase = $data.phase,
            error = $data.error,
            time = $data.time,
        )
    };
}

macro_rules! catalog {
    ($($key:ident => $value:literal),+ $(,)?) => {
        pub(super) const fn text(message: Text) -> &'static str {
            match message {
                $(Text::$key => $value,)+
            }
        }
    };
}

#[derive(Clone, Copy)]
pub enum Text {
    ReaderUnchecked,
    AiWaiting,
    ObservedSessions,
    Discover,
    Recheck,
    ManualCheck,
    Checking,
    WaitForTransfer,
    LoadingStatus,
    OtherClients,
    CopyConfig,
    ConnectAi,
    CopyProgram,
    Help,
    Folders,
    Uploads,
    Exports,
    ReaderAddress,
    AddressClipboard,
    AddressReset,
    AutoDiscovery,
    StartAtLogin,
    StartupOn,
    StartupOff,
    Settings,
    LanguageMenu,
    CopyDiagnostics,
    UpdateCheck,
    UpdateChecking,
    UpdateCurrent,
    UpdateUnavailable,
    Quit,
    SelectPrompt,
    VerifyPrompt,
    ConfirmPrompt,
    ChannelUnavailable,
    ChannelNewer,
    SessionStale,
    SessionConnected,
    NotChecked,
    ReaderMissing,
    SelectedReaderMissing,
    MultipleReaders,
    ReaderUnreachable,
    SendingBook,
    VerifyingBook,
    BuildingFont,
    PreviewingLibrary,
    OrganizingLibrary,
    Queued,
    Running,
    OptimizingEpub,
    Sending,
    Verifying,
    AwaitingConfirmation,
    BookVerified,
    LibraryPreviewed,
    Previewed,
    WriteUnverified,
    Cancelled,
    RebootPending,
    FirmwareStaged,
    ConfirmOnReader,
    TargetExists,
    FileScope,
    Repreview,
    Failed,
    LibraryOrganized,
    Completed,
    Welcome,
    AlreadyRunning,
    Ok,
    Cancel,
    Close,
    ClipboardWriteFailed,
    InvalidAddress,
    SaveAddressFailed,
    SaveLanguageFailed,
    AddressChanged,
    OpenFolderFailed,
    StartupFailed,
    ReaderBusy,
    ProbeMissing,
    ProbeTimeout,
    ProbeFailed,
    UpdatePrompt,
    DownloadPageFailed,
    ProgramLocationUnknown,
    InstallBeforeCopying,
    HelperMissing,
    HelperInvalid,
    HelperNotExecutable,
    HelperPathEncoding,
    HelperStartFailed,
    VerifyInstructions,
    SelectInstructions,
    ConfirmInstructions,
    HelpInstructions,
    AiStaleOne,
    AiConnectedOne,
}

impl Text {
    pub const fn in_language(self, language: Language) -> &'static str {
        match language {
            Language::English => en::text(self),
            Language::SimplifiedChinese => zh_cn::text(self),
            Language::French => fr::text(self),
            Language::German => de::text(self),
            Language::Italian => it::text(self),
            Language::Spanish => es::text(self),
            Language::Japanese => ja::text(self),
            Language::Korean => ko::text(self),
        }
    }
}

mod de;
mod en;
mod es;
mod fr;
mod it;
mod ja;
mod ko;
mod zh_cn;
