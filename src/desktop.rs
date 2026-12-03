use crate::model::{self, text};
use crosspoint_desktop_status::{ErrorCode, Outcome, Phase, Publisher, Receipt, Tool, now};
use serde_json::Value;
use uuid::Uuid;

pub fn start() -> Option<(Publisher, std::thread::JoinHandle<()>)> {
    let path = model::config("DESKTOP_STATUS_DIR").filter(|path| !path.is_empty())?;
    Publisher::start(path.into(), env!("CARGO_PKG_VERSION")).ok()
}

#[derive(Clone)]
pub struct Job {
    publisher: Publisher,
    id: Uuid,
    tool: Tool,
}

impl Job {
    pub fn queue(publisher: &Publisher, name: &str) -> Option<Self> {
        let tool = Tool::from_wire(name)?;
        Some(Self {
            publisher: publisher.clone(),
            id: publisher.queue(tool),
            tool,
        })
    }

    pub fn phase(&self, phase: Phase, bytes: Option<(usize, usize)>) {
        self.publisher.phase(self.id, phase, bytes);
    }

    pub fn finish(&self, result: &Value) {
        self.publisher.finish(self.id, self.receipt(result));
    }

    fn receipt(&self, result: &Value) -> Option<Receipt> {
        use Tool::*;
        if !matches!(
            self.tool,
            UploadEbook
                | DownloadEbook
                | OrganizeLibrary
                | ApplyLibraryPlan
                | UpdateSettings
                | ReadingProfileSave
                | ReadingProfileApply
                | BuildFont
                | InstallFont
                | SetSleepImage
                | ExportClippings
                | InstallDictionary
                | ManageWifi
                | ManageOpds
                | ExportVocabulary
                | SetSleepOverlay
                | StageFirmwareUpdate
                | UpdateSystemSettingsFile
        ) {
            return None;
        }
        let data = &result["data"];
        let error_code = ErrorCode::from_wire(text(result, "code"));
        let outcome = match text(result, "state") {
            "unknown" => Outcome::Unknown,
            "cancelled" => Outcome::Cancelled,
            "failed" if error_code == Some(ErrorCode::Declined) => Outcome::Cancelled,
            "failed" if error_code == Some(ErrorCode::SettingsRebootPending) => {
                Outcome::RebootPending
            }
            "failed" => Outcome::Failed,
            "completed" => match self.tool {
                UploadEbook if data["checksum_verified"] == true => Outcome::VerifiedBook,
                UploadEbook => Outcome::Unknown,
                OrganizeLibrary if data["plan_id"].is_string() => Outcome::Previewed,
                UpdateSettings | ReadingProfileApply if data["preview"] == true => {
                    Outcome::Previewed
                }
                SetSleepImage if data["file_verified"] == false && data["preview"].is_object() => {
                    Outcome::Previewed
                }
                _ if data["preview_only"] == true => Outcome::Previewed,
                StageFirmwareUpdate
                    if data["staged"] == true && data["pending_device_confirmation"] == true =>
                {
                    Outcome::FirmwareStaged
                }
                _ if data["pending_reboot"] == true => Outcome::RebootPending,
                _ if data["pending_device_confirmation"] == true => Outcome::DeviceConfirmation,
                _ => Outcome::Completed,
            },
            _ => return None,
        };
        Some(Receipt {
            tool: self.tool,
            finished_at: now(),
            outcome,
            error_code,
        })
    }
}
