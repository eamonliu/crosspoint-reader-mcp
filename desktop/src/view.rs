use crate::i18n::{Diagnostics, Language, Text};
use crosspoint_desktop_status::{
    DEVICE_FRESH_MS, Device, ErrorCode, HEARTBEAT_MS, Job, Lifecycle, Outcome, Phase, RETAIN_MS,
    Reachability, Receipt, Scan, Snapshot, Tool, now,
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Icon {
    #[default]
    Idle,
    Activity,
    Warning,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Action {
    Discover,
    Check,
    Select,
    Verify,
    OpenUploads,
    Confirm,
}

impl Action {
    pub fn title(self, language: Language) -> &'static str {
        let text = match self {
            Self::Discover => Text::Discover,
            Self::Check => Text::Recheck,
            Self::Select => Text::SelectPrompt,
            Self::Verify => Text::VerifyPrompt,
            Self::OpenUploads => Text::Uploads,
            Self::Confirm => Text::ConfirmPrompt,
        };
        text.in_language(language)
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct View {
    pub language: Language,
    pub reader: String,
    pub ai: String,
    pub activity: String,
    pub sessions: Vec<(String, String)>,
    pub jobs: Vec<(String, String)>,
    pub icon: Icon,
    pub action: Action,
    pub can_probe: bool,
    pub probing: bool,
    pub diagnostic: String,
    pub channel_notice: String,
}

#[derive(Default)]
pub struct Aggregate {
    snapshots: HashMap<String, Snapshot>,
    pub last_seen: Option<Device>,
    last_poll: Option<i64>,
    grace_until: Option<Instant>,
}

pub struct Inputs<'a> {
    pub language: Language,
    pub manual: Option<&'a Device>,
    pub probe_message: Option<(i64, Text)>,
    pub probing: bool,
    pub channel_ok: bool,
}

impl Aggregate {
    pub fn update(&mut self, scan: Scan) {
        let mut seen = HashSet::new();
        for snapshot in scan.snapshots {
            let id = snapshot.session_id.to_string();
            seen.insert(id.clone());
            if self
                .snapshots
                .get(&id)
                .is_none_or(|old| old.seq < snapshot.seq)
            {
                self.snapshots.insert(id, snapshot);
            }
        }
        self.snapshots.retain(|id, _| seen.contains(id));
    }

    pub fn view(&mut self, inputs: Inputs<'_>, future_version: bool) -> View {
        let language = inputs.language;
        let phrases = language.phrases();
        let instant = Instant::now();
        let now = now();
        if self
            .last_poll
            .is_some_and(|last| now.saturating_sub(last) > 8000)
        {
            self.grace_until = Some(instant + Duration::from_millis(HEARTBEAT_MS as u64));
        }
        self.last_poll = Some(now);
        let grace = self.grace_until.is_some_and(|until| instant < until);
        let mut sessions: Vec<_> = self.snapshots.iter().collect();
        sessions.sort_by(|(a, _), (b, _)| a.cmp(b));

        let mut reader = inputs.manual;
        let mut last_seen = self.last_seen.as_ref();
        if let Some(device) = inputs.manual {
            keep_last_seen(&mut last_seen, device);
        }
        let mut last: Option<(&str, Receipt)> = None;
        let mut pending: Option<(&str, Receipt)> = None;
        let mut active_count = 0;
        let mut waiting_count = 0;
        let mut job_count = 0;
        let mut busy = false;
        let mut awaiting = false;
        let mut latest_phase = None;
        let mut session_rows = Vec::new();
        let mut job_rows = Vec::new();
        for (id, session) in sessions {
            if let Some(device) = session.device.as_ref() {
                keep_last_seen(&mut last_seen, device);
                if reader.is_none_or(|previous| device.observed_at > previous.observed_at) {
                    reader = Some(device);
                }
            }
            let active = session.fresh(now);
            let stale = !active && session.lifecycle == Lifecycle::Initialized;
            let visible = session.lifecycle == Lifecycle::Initialized;
            if visible {
                let label = session
                    .client_label
                    .clone()
                    .unwrap_or_else(|| (phrases.client)(session_rows.len() + 1));
                let suffix = if stale {
                    waiting_count += 1;
                    Text::SessionStale.in_language(language).to_owned()
                } else {
                    active_count += 1;
                    match session.jobs.as_slice() {
                        [] => Text::SessionConnected.in_language(language).to_owned(),
                        [job] => job_title(job, language),
                        jobs => (phrases.operations)(jobs.len()),
                    }
                };
                session_rows.push((format!("ai-{id}"), format!("{label} · {suffix}")));
                if active {
                    for job in &session.jobs {
                        job_count += 1;
                        busy |= matches!(job.phase, Phase::Sending | Phase::Verifying);
                        awaiting |= job.phase == Phase::AwaitingConfirmation;
                        latest_phase = Some(job.phase);
                        job_rows.push((
                            format!("job-{}", job.job_id),
                            format!("{label} · {}", job_title(job, language)),
                        ));
                    }
                }
            }
            let receipt = if stale && !grace {
                session
                    .jobs
                    .iter()
                    .find(|job| write_may_have_started(job))
                    .map(|job| Receipt {
                        tool: job.tool,
                        finished_at: session.updated_at,
                        outcome: Outcome::Unknown,
                        error_code: None,
                    })
            } else {
                None
            };
            let result = receipt.or_else(|| session.last_result.clone());
            if let Some(result) =
                result.filter(|result| now.saturating_sub(result.finished_at) <= RETAIN_MS)
            {
                let entry = (id.as_str(), result);
                if entry.1.outcome == Outcome::Unknown
                    && pending
                        .as_ref()
                        .is_none_or(|old| old.1.finished_at < entry.1.finished_at)
                {
                    pending = Some(entry.clone());
                }
                if last
                    .as_ref()
                    .is_none_or(|old| old.1.finished_at < entry.1.finished_at)
                {
                    last = Some(entry);
                }
            }
        }

        let channel_notice = match (inputs.channel_ok, future_version) {
            (false, _) => Text::ChannelUnavailable.in_language(language),
            (true, true) => Text::ChannelNewer.in_language(language),
            _ => "",
        };
        let ai = match (active_count, waiting_count) {
            (0, 0) => Text::AiWaiting.in_language(language).to_owned(),
            (0, 1) => Text::AiStaleOne.in_language(language).to_owned(),
            (0, waiting) => (phrases.ai_stale)(waiting),
            (1, 0) => Text::AiConnectedOne.in_language(language).to_owned(),
            (active, 0) => (phrases.ai_connected)(active),
            (active, waiting) => (phrases.ai_mixed)(active, waiting),
        };
        if let Some((id, result)) = &pending {
            job_rows.push((
                format!("pending-{id}"),
                format!(
                    "{} · {}",
                    clock(result.finished_at),
                    receipt_title(result).in_language(language)
                ),
            ));
        }
        if let Some((id, result)) = &last
            && pending
                .as_ref()
                .is_none_or(|(pending_id, _)| id != pending_id)
        {
            job_rows.push((
                format!("recent-{id}"),
                format!(
                    "{} · {}",
                    clock(result.finished_at),
                    receipt_title(result).in_language(language)
                ),
            ));
        }

        let probe_message = inputs
            .probe_message
            .filter(|(at, _)| {
                now.saturating_sub(*at) < DEVICE_FRESH_MS
                    && reader.is_none_or(|device| device.observed_at <= *at)
            })
            .map(|(_, message)| message.in_language(language));
        let recent_device = reader.filter(|d| now.saturating_sub(d.observed_at) < DEVICE_FRESH_MS);
        let observed = recent_device.map(|d| d.reachability);
        let last_seen = last_seen
            .filter(|device| (0..RETAIN_MS).contains(&now.saturating_sub(device.observed_at)));
        let action = if pending.is_some() {
            Action::Verify
        } else if awaiting
            || last.as_ref().is_some_and(|(_, result)| {
                result.error_code == Some(ErrorCode::ConfirmationRequired)
            })
        {
            Action::Confirm
        } else if matches!(
            observed,
            Some(Reachability::Multiple | Reachability::SelectedMissing)
        ) {
            Action::Select
        } else if last
            .as_ref()
            .is_some_and(|(_, result)| result.error_code == Some(ErrorCode::FileScope))
        {
            Action::OpenUploads
        } else if reader.is_some() || last_seen.is_some() {
            Action::Check
        } else {
            Action::Discover
        };
        let problem = pending.is_some()
            || matches!(
                observed,
                Some(
                    Reachability::NotFound
                        | Reachability::Unreachable
                        | Reachability::SelectedMissing
                        | Reachability::Multiple
                )
            )
            || last.as_ref().is_some_and(|(_, result)| {
                matches!(
                    result.outcome,
                    Outcome::RebootPending | Outcome::FirmwareStaged | Outcome::DeviceConfirmation
                )
            });
        let icon = if pending.is_some() {
            Icon::Warning
        } else if job_count > 0 {
            Icon::Activity
        } else if problem || !inputs.channel_ok || probe_message.is_some() {
            Icon::Warning
        } else {
            Icon::Idle
        };

        let history = last_seen.map(|device| {
            let reader = reader_label(device);
            let time = clock(device.observed_at);
            (phrases.last_seen)(&reader, &time)
        });
        let reader_title = if inputs.probing {
            Text::Checking.in_language(language).to_owned()
        } else if let Some(message) = probe_message {
            history.map_or_else(
                || message.to_owned(),
                |history| format!("{message} · {history}"),
            )
        } else if let Some(device) = recent_device {
            device_title(device, language)
        } else if let Some(history) = history {
            history
        } else if let Some(device) = reader {
            let time = clock(device.observed_at);
            (phrases.last_checked)(&time)
        } else {
            Text::NotChecked.in_language(language).to_owned()
        };
        self.last_seen = last_seen.cloned();
        let result = pending.as_ref().or(last.as_ref()).map(|(_, result)| result);
        let activity = match job_count {
            0 => result
                .map(|result| {
                    let time = clock(result.finished_at);
                    let title = receipt_title(result).in_language(language);
                    (phrases.recent)(&time, title)
                })
                .unwrap_or_default(),
            1 => job_rows[0].1.clone(),
            count => (phrases.operations)(count),
        };
        let version = env!("CARGO_PKG_VERSION");
        let platform = std::env::consts::OS;
        let arch = std::env::consts::ARCH;
        let phase = latest_phase
            .map(|phase| phase_title(phase).in_language(language))
            .unwrap_or("—");
        let error = result
            .and_then(|r| r.error_code)
            .map(ErrorCode::as_str)
            .unwrap_or("—");
        let time = result
            .map(|r| clock(r.finished_at))
            .unwrap_or_else(|| "—".to_owned());
        let diagnostic = (phrases.diagnostic)(&Diagnostics {
            version,
            platform,
            arch,
            connected: active_count,
            stale: waiting_count,
            phase,
            error,
            time: &time,
        });
        View {
            language,
            reader: (phrases.reader)(&reader_title),
            ai,
            activity,
            sessions: session_rows,
            jobs: job_rows,
            icon,
            action,
            probing: inputs.probing,
            can_probe: !busy && !inputs.probing,
            diagnostic,
            channel_notice: channel_notice.to_owned(),
        }
    }
}

fn write_may_have_started(job: &Job) -> bool {
    use Tool::*;
    match job.phase {
        Phase::Sending | Phase::Verifying => true,
        Phase::Running => matches!(
            job.tool,
            UploadEbook
                | ApplyLibraryPlan
                | UpdateSettings
                | ReadingProfileApply
                | InstallFont
                | SetSleepImage
                | InstallDictionary
                | ManageWifi
                | ManageOpds
                | SetSleepOverlay
                | StageFirmwareUpdate
                | UpdateSystemSettingsFile
        ),
        _ => false,
    }
}

fn clock(timestamp: i64) -> String {
    let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(timestamp / 1000) else {
        return "—".to_owned();
    };
    let local = time::UtcOffset::local_offset_at(utc)
        .ok()
        .and_then(|offset| utc.checked_to_offset(offset))
        .unwrap_or(utc);
    format!("{:02}:{:02}", local.hour(), local.minute())
}

fn keep_last_seen<'a>(last_seen: &mut Option<&'a Device>, candidate: &'a Device) {
    if candidate.reachability == Reachability::Reachable
        && last_seen.is_none_or(|last| candidate.observed_at > last.observed_at)
    {
        *last_seen = Some(candidate);
    }
}

fn reader_label(device: &Device) -> String {
    let label = device.label.as_deref().unwrap_or("CrossPoint");
    match device.short_id.as_deref() {
        Some(id) => format!("{label} · {id}"),
        None => label.to_owned(),
    }
}

fn device_title(device: &Device, language: Language) -> String {
    let text = match device.reachability {
        Reachability::Reachable => return format!("{} · Wi-Fi", reader_label(device)),
        Reachability::NotFound => Text::ReaderMissing,
        Reachability::SelectedMissing => Text::SelectedReaderMissing,
        Reachability::Multiple => {
            if let Some(count) = device.candidates {
                return (language.phrases().readers_found)(count);
            }
            Text::MultipleReaders
        }
        Reachability::Unreachable => Text::ReaderUnreachable,
    };
    text.in_language(language).to_owned()
}

fn job_title(job: &Job, language: Language) -> String {
    let title = match (job.tool, job.phase) {
        (Tool::UploadEbook, Phase::Sending) => Text::SendingBook,
        (Tool::UploadEbook, Phase::Verifying) => Text::VerifyingBook,
        (Tool::BuildFont, Phase::Running) => Text::BuildingFont,
        (Tool::OrganizeLibrary, Phase::Running) => Text::PreviewingLibrary,
        (Tool::ApplyLibraryPlan, Phase::Running) => Text::OrganizingLibrary,
        _ => phase_title(job.phase),
    }
    .in_language(language);
    match (job.phase, job.bytes_done, job.bytes_total) {
        (Phase::Sending, Some(done), Some(total)) if done <= total && total > 0 => {
            let mib = 1024.0 * 1024.0;
            (language.phrases().progress)(title, done as f64 / mib, total as f64 / mib)
        }
        _ => title.to_owned(),
    }
}

fn phase_title(phase: Phase) -> Text {
    match phase {
        Phase::Queued => Text::Queued,
        Phase::Running => Text::Running,
        Phase::Preparing => Text::OptimizingEpub,
        Phase::Sending => Text::Sending,
        Phase::Verifying => Text::Verifying,
        Phase::AwaitingConfirmation => Text::AwaitingConfirmation,
    }
}

fn receipt_title(result: &Receipt) -> Text {
    match (result.outcome, result.error_code, result.tool) {
        (Outcome::VerifiedBook, _, _) => Text::BookVerified,
        (Outcome::Previewed, _, Tool::OrganizeLibrary) => Text::LibraryPreviewed,
        (Outcome::Previewed, _, _) => Text::Previewed,
        (Outcome::Unknown, _, _) => Text::WriteUnverified,
        (Outcome::Cancelled, _, _) => Text::Cancelled,
        (Outcome::RebootPending, _, _) => Text::RebootPending,
        (Outcome::FirmwareStaged, _, _) => Text::FirmwareStaged,
        (Outcome::DeviceConfirmation, _, _) => Text::ConfirmOnReader,
        (Outcome::Failed, Some(ErrorCode::TargetExists), _) => Text::TargetExists,
        (Outcome::Failed, Some(ErrorCode::FileScope), _) => Text::FileScope,
        (Outcome::Failed, Some(ErrorCode::PlanExpired | ErrorCode::PlanConflict), _) => {
            Text::Repreview
        }
        (Outcome::Failed, Some(ErrorCode::ConfirmationRequired), _) => Text::AwaitingConfirmation,
        (Outcome::Failed, _, _) => Text::Failed,
        (Outcome::Completed, _, Tool::ApplyLibraryPlan) => Text::LibraryOrganized,
        (Outcome::Completed, _, _) => Text::Completed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_writes_need_verification_and_duplicate_seq_does_not_refresh() {
        let mut aggregate = Aggregate::default();
        let timestamp = now() - crosspoint_desktop_status::SESSION_FRESH_MS - 1000;
        let mut snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "schema_version":1,
            "session_id":"7fa12fd6-4d2a-4ef0-8fe0-184206dad67b",
            "seq":1,
            "updated_at":timestamp,
            "lifecycle":"initialized",
            "client_label":"Test client",
            "server_version":"0.1.0",
            "device":null,
            "jobs":[{"job_id":"5d1ab4f9-324d-4e49-a9d5-c69d24f1a003","tool":"epaper_upload_ebook","phase":"verifying"}],
            "last_result":null
        })).unwrap();
        let inputs = || Inputs {
            language: Language::English,
            manual: None,
            probe_message: None,
            probing: false,
            channel_ok: true,
        };
        let scan = |snapshot| Scan {
            snapshots: vec![snapshot],
            future_version: false,
        };
        aggregate.update(scan(snapshot.clone()));
        let stale = aggregate.view(inputs(), false);
        assert!(stale.ai.contains("out of date"));
        assert!(stale.activity.contains("needs verification"));
        assert!(stale.action == Action::Verify && stale.can_probe);
        snapshot.updated_at = now();
        aggregate.update(scan(snapshot.clone()));
        assert_eq!(aggregate.view(inputs(), false).ai, stale.ai);
        snapshot.seq += 1;
        aggregate.update(scan(snapshot));
        let fresh = aggregate.view(inputs(), false);
        assert!(fresh.ai.contains("1 session connected"));
        assert!(fresh.activity.contains("Verifying"));
        assert!(!fresh.can_probe);
    }

    #[test]
    fn stale_device_remains_identifiable_and_is_displayed_after_restart() {
        let mut aggregate = Aggregate::default();
        let mut device = Device::new(Reachability::Reachable, "X3", None, None);
        device.observed_at -= DEVICE_FRESH_MS + 1;
        let input = |manual, language| Inputs {
            language,
            manual,
            probe_message: None,
            probing: false,
            channel_ok: true,
        };
        let stale = aggregate.view(input(Some(&device), Language::SimplifiedChinese), false);
        assert!(stale.reader.contains("上次见到 X3"), "{}", stale.reader);
        assert!(!stale.reader.contains("Wi-Fi"));
        let mut restarted = Aggregate {
            last_seen: aggregate.last_seen.clone(),
            ..Aggregate::default()
        };
        let first = restarted.view(input(None, Language::SimplifiedChinese), false);
        assert_eq!(first.reader, stale.reader);
        assert!(first.action == Action::Check);
        let titles = [
            "Last seen: X3",
            "上次见到 X3",
            "Dernière détection : X3",
            "Zuletzt erkannt: X3",
            "Ultimo rilevamento: X3",
            "Última detección: X3",
            "前回の検出：X3",
            "마지막 발견: X3",
        ];
        for (language, title) in Language::ALL.into_iter().zip(titles) {
            let switched = restarted.view(input(None, language), false);
            assert!(switched.reader.contains(title), "{}", switched.reader);
            assert!(switched.action == first.action);
        }
    }
}
