mod publisher;

pub use publisher::Publisher;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const STATUS_ENV: &str = "CROSSPIONT_DESKTOP_STATUS_DIR";
pub const LEGACY_STATUS_ENV: &str = "CPLINK_DESKTOP_STATUS_DIR";
pub const SESSION_DIR: &str = "sessions";
pub const SCHEMA_VERSION: u32 = 1;
pub const HEARTBEAT_MS: i64 = 5_000;
pub const SESSION_FRESH_MS: i64 = 20_000;
pub const DEVICE_FRESH_MS: i64 = 30_000;
pub const RETAIN_MS: i64 = 86_400_000;
const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024;
const MAX_JOBS: usize = 128;

// Timestamps are UTC milliseconds since the Unix epoch.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn label(value: &str) -> Option<String> {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
        .take(64)
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    Starting,
    Initialized,
    Closed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reachability {
    Reachable,
    NotFound,
    SelectedMissing,
    Multiple,
    Unreachable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Device {
    pub reachability: Reachability,
    pub observed_at: i64,
    pub label: Option<String>,
    pub short_id: Option<String>,
    pub candidates: Option<u8>,
}

impl Device {
    pub fn new(
        reachability: Reachability,
        name: &str,
        id: Option<&str>,
        candidates: Option<u8>,
    ) -> Self {
        Self {
            reachability,
            observed_at: now(),
            label: label(name),
            short_id: id
                .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|id| id[..8].to_owned()),
            candidates,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Running,
    Preparing,
    Sending,
    Verifying,
    AwaitingConfirmation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    VerifiedBook,
    Previewed,
    Unknown,
    Failed,
    Cancelled,
    RebootPending,
    FirmwareStaged,
    DeviceConfirmation,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Job {
    pub job_id: Uuid,
    pub tool: Tool,
    pub phase: Phase,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Receipt {
    pub tool: Tool,
    pub finished_at: i64,
    pub outcome: Outcome,
    pub error_code: Option<ErrorCode>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub schema_version: u32,
    pub session_id: Uuid,
    pub seq: u64,
    pub updated_at: i64,
    pub lifecycle: Lifecycle,
    pub client_label: Option<String>,
    pub server_version: String,
    pub device: Option<Device>,
    pub jobs: Vec<Job>,
    pub last_result: Option<Receipt>,
}

impl Snapshot {
    pub fn fresh(&self, at: i64) -> bool {
        self.lifecycle != Lifecycle::Closed
            && (0..SESSION_FRESH_MS).contains(&(at - self.updated_at))
    }
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a directory",
        ));
    }
    Ok(())
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    serde_json::to_writer(file.as_file_mut(), value)?;
    file.as_file_mut().flush()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[derive(Default)]
pub struct Scan {
    pub snapshots: Vec<Snapshot>,
    pub future_version: bool,
}

pub fn scan(runtime: &Path) -> io::Result<Scan> {
    let directory = runtime.join(SESSION_DIR);
    let mut scan = Scan::default();
    match fs::symlink_metadata(&directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(scan),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
        Err(e) => return Err(e),
    }
    for entry in fs::read_dir(directory)?.flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if path.file_name().and_then(|s| s.to_str()) != Some(&format!("{id}.json"))
            || !entry.file_type().is_ok_and(|t| t.is_file())
            || !entry
                .metadata()
                .is_ok_and(|m| m.len() <= MAX_SNAPSHOT_BYTES)
        {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file
            .take(MAX_SNAPSHOT_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_SNAPSHOT_BYTES
        {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let version = value["schema_version"].as_u64().unwrap_or_default();
        let at = now();
        if version > u64::from(SCHEMA_VERSION) {
            scan.future_version = true;
            continue;
        }
        let Ok(mut snapshot) = serde_json::from_value::<Snapshot>(value) else {
            continue;
        };
        if snapshot.schema_version != SCHEMA_VERSION
            || snapshot.session_id != id
            || snapshot.seq == 0
            || !(0..=at.saturating_add(HEARTBEAT_MS)).contains(&snapshot.updated_at)
            || snapshot.jobs.len() > MAX_JOBS
            || snapshot.server_version.len() > 64
        {
            continue;
        }
        if at.saturating_sub(snapshot.updated_at) > RETAIN_MS {
            // Reread the file metadata before removing in case a process has resumed writing.
            if fs::symlink_metadata(&path).is_ok_and(|metadata| {
                metadata.is_file()
                    && metadata.modified().is_ok_and(|modified| {
                        modified
                            .elapsed()
                            .is_ok_and(|age| age.as_millis() > RETAIN_MS as u128)
                    })
            }) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        snapshot.client_label = snapshot.client_label.as_deref().and_then(label);
        if let Some(device) = &mut snapshot.device {
            device.label = device.label.as_deref().and_then(label);
            device.short_id = device
                .short_id
                .take()
                .filter(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()));
            device.observed_at = device.observed_at.clamp(0, snapshot.updated_at);
        }
        if let Some(result) = &mut snapshot.last_result {
            result.finished_at = result.finished_at.clamp(0, snapshot.updated_at);
        }
        scan.snapshots.push(snapshot);
    }
    Ok(scan)
}

macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
        pub enum $name {
            $(#[serde(rename = $wire)] $variant),+
        }

        impl $name {
            pub fn from_wire(value: &str) -> Option<Self> {
                match value {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }
        }
    };
}

wire_enum!(Tool {
    GetCapabilities => "epaper_get_capabilities",
    GetStatus => "epaper_get_status",
    ListFiles => "epaper_list_files",
    GetFileInfo => "epaper_get_file_info",
    UploadEbook => "epaper_upload_ebook",
    DiscoverDevices => "epaper_discover_devices",
    SelectDevice => "epaper_select_device",
    SetDeviceAlias => "epaper_set_device_alias",
    DownloadEbook => "epaper_download_ebook",
    OrganizeLibrary => "epaper_organize_library",
    ApplyLibraryPlan => "epaper_apply_library_plan",
    GetSettings => "epaper_get_settings",
    UpdateSettings => "epaper_update_settings",
    ReadingProfileList => "epaper_reading_profile_list",
    ReadingProfileSave => "epaper_reading_profile_save",
    ReadingProfileApply => "epaper_reading_profile_apply",
    BuildFont => "epaper_build_font",
    ListFonts => "epaper_list_fonts",
    InstallFont => "epaper_install_font",
    SetSleepImage => "epaper_set_sleep_image",
    ListRecentBooks => "epaper_list_recent_books",
    GetReadingProgress => "epaper_get_reading_progress",
    ListBookmarks => "epaper_list_bookmarks",
    ExportClippings => "epaper_export_clippings",
    InstallDictionary => "epaper_install_dictionary",
    ListWifi => "epaper_list_wifi",
    ManageWifi => "epaper_manage_wifi",
    ListOpds => "epaper_list_opds",
    ManageOpds => "epaper_manage_opds",
    GetReadingHistory => "epaper_get_reading_history",
    GetReadingStats => "epaper_get_reading_stats",
    ExportVocabulary => "epaper_export_vocabulary",
    SetSleepOverlay => "epaper_set_sleep_overlay",
    StageFirmwareUpdate => "epaper_stage_firmware_update",
    UpdateSystemSettingsFile => "epaper_update_system_settings_file",
});

wire_enum!(ErrorCode {
    Aborted => "ABORTED",
    AccessDenied => "ACCESS_DENIED",
    AssetUploadUnverified => "ASSET_UPLOAD_UNVERIFIED",
    ConfirmationRequired => "CONFIRMATION_REQUIRED",
    CredentialWriteUnverified => "CREDENTIAL_WRITE_UNVERIFIED",
    Declined => "DECLINED",
    DeviceChanged => "DEVICE_CHANGED",
    DeviceSelection => "DEVICE_SELECTION",
    DictionaryActivationUnverified => "DICTIONARY_ACTIVATION_UNVERIFIED",
    DictionaryUnregistered => "DICTIONARY_UNREGISTERED",
    ExportExists => "EXPORT_EXISTS",
    ExportScope => "EXPORT_SCOPE",
    FileChanged => "FILE_CHANGED",
    FileNotFound => "FILE_NOT_FOUND",
    FileScope => "FILE_SCOPE",
    FirmwareChecksumMismatch => "FIRMWARE_CHECKSUM_MISMATCH",
    FontUploadUnverified => "FONT_UPLOAD_UNVERIFIED",
    IdentityUnavailable => "IDENTITY_UNAVAILABLE",
    InvalidArguments => "INVALID_ARGUMENTS",
    LibraryUnverified => "LIBRARY_UNVERIFIED",
    MultipleDevices => "MULTIPLE_DEVICES",
    NoDeviceFound => "NO_DEVICE_FOUND",
    OverlayModeUnverified => "OVERLAY_MODE_UNVERIFIED",
    OverlayUploadUnverified => "OVERLAY_UPLOAD_UNVERIFIED",
    PlanConflict => "PLAN_CONFLICT",
    PlanExpired => "PLAN_EXPIRED",
    SelectedDeviceNotFound => "SELECTED_DEVICE_NOT_FOUND",
    SettingsBusy => "SETTINGS_BUSY",
    SettingsConflict => "SETTINGS_CONFLICT",
    SettingsFileWriteUnverified => "SETTINGS_FILE_WRITE_UNVERIFIED",
    SettingsPartial => "SETTINGS_PARTIAL",
    SettingsRebootPending => "SETTINGS_REBOOT_PENDING",
    SettingsUnverified => "SETTINGS_UNVERIFIED",
    SleepFixedRenameUnverified => "SLEEP_FIXED_RENAME_UNVERIFIED",
    SleepModeUnverified => "SLEEP_MODE_UNVERIFIED",
    SleepUnverified => "SLEEP_UNVERIFIED",
    TargetExists => "TARGET_EXISTS",
    UnverifiedCommit => "UNVERIFIED_COMMIT",
    WifiUnavailable => "WIFI_UNAVAILABLE",
    WifiUploadRejected => "WIFI_UPLOAD_REJECTED",
    WifiUploadUncertain => "WIFI_UPLOAD_UNCERTAIN",
});
