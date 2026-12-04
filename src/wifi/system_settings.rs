use super::{reading::Firmware, *};
use serde_json::Map;

const SETTINGS_PATH: &str = "/.crosspoint/settings.json";
const MAX_SETTINGS_BYTES: usize = 512 * 1024;
const BASE_LANGUAGES: &[&str] = &[
    "AR", "AZ", "BE", "BG", "BS", "CA", "CAV", "CS", "DA", "DE", "EN", "ES", "FA", "FI", "FR",
    "HE", "HU", "ID", "IT", "KK", "LT", "NB", "NL", "OOK", "PL", "PT", "P2", "RO", "RU", "SI",
    "SK", "SV", "TR", "UK", "VI",
];
const FRONT_BUTTONS: [&str; 4] = [
    "frontButtonBack",
    "frontButtonConfirm",
    "frontButtonLeft",
    "frontButtonRight",
];

fn error() -> Error {
    Error::new(
        "SETTINGS_FILE_FORMAT",
        "The reader's settings file or requested settings could not be validated",
    )
}
fn pending_restart() -> Error {
    Error::new(
        "SETTINGS_REBOOT_PENDING",
        "Exit File Transfer and reconnect after the reader restarts before writing any more settings",
    )
}

pub(super) fn boot_epoch(status: &Status) -> Result<i64> {
    let uptime = status
        .uptime
        .as_ref()
        .and_then(|n| n.as_u64())
        .filter(|n| *n <= u64::from(u32::MAX) / 1000)
        .ok_or_else(|| {
            Error::new(
                "UPTIME_UNAVAILABLE",
                "The reader must report valid uptime for a controlled settings-file write",
            )
        })?;
    Ok(status.observed_at_unix - uptime as i64)
}

fn allowlisted(key: &str, firmware: Firmware, model: &str) -> bool {
    match key {
        "language" | "keyboardLayouts" => firmware.stock(),
        "uiFontFamilyName" => firmware == Firmware::StockModern,
        key => {
            firmware.stock() && FRONT_BUTTONS.contains(&key) && board::remaps_front_buttons(model)
        }
    }
}

fn exposed(values: &Map<String, Value>, firmware: Firmware, model: &str) -> Value {
    Value::Object(
        values
            .iter()
            .filter(|(k, _)| allowlisted(k, firmware, model))
            .map(|(k, v)| {
                (
                    k.clone(),
                    if v.is_number() || v.is_string() {
                        v.clone()
                    } else {
                        Value::Null
                    },
                )
            })
            .collect(),
    )
}

fn parse_settings(bytes: &[u8], firmware: Firmware) -> Result<Map<String, Value>> {
    let settings: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| error())?;
    // Stock 2.1 writes these two reader settings even when the UI font is at its default.
    if firmware == Firmware::StockModern
        && (!settings.get("fontFamily").is_some_and(Value::is_u64)
            || !settings.get("fontSize").is_some_and(Value::is_u64)
            || !settings
                .get("uiFontFamilyName")
                .is_none_or(Value::is_string))
    {
        return Err(error());
    }
    Ok(settings)
}

fn has_reader_font_settings(settings: &[settings::Setting]) -> bool {
    ["fontFamily", "fontSize"]
        .iter()
        .all(|key| settings.iter().any(|setting| setting.key == *key))
}

fn no_settings_file() -> Error {
    Error::new(
        "NO_SAVED_DATA",
        "The reader has no saved main settings file",
    )
}

fn settings_conflict() -> Error {
    Error::new(
        "SETTINGS_FILE_CONFLICT",
        "The current settings differ from the preview. Preview them again",
    )
}

#[derive(Deserialize)]
struct BackupRecord {
    device_id: String,
    version: String,
    model: String,
    name: String,
    sha256: String,
}

impl Wifi {
    pub(super) fn require_settings_ready(&self, s: &Status) -> Result<()> {
        if self.settings_pending(s)? {
            return Err(pending_restart());
        }
        Ok(())
    }

    pub(super) fn settings_pending(&self, s: &Status) -> Result<bool> {
        let Some(id) = s.device_id.as_deref() else {
            return Ok(false);
        };
        let key = format!("pending-settings-{id}");
        let Some(record) = self.host.read(&key)? else {
            return Ok(false);
        };
        if record.is_null() {
            return Ok(false);
        }
        let before = record["boot_epoch"].as_i64().ok_or_else(error)?;
        Ok(!boot_epoch(s).is_ok_and(|now| now > before.saturating_add(2)))
    }

    async fn read_system_settings(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        self.read_record(s, SETTINGS_PATH, MAX_SETTINGS_BYTES, cancel)
            .await?
            .ok_or_else(no_settings_file)
    }

    pub(super) async fn supports_system_settings_file(
        &self,
        s: &Status,
        firmware: Firmware,
        settings: &[settings::Setting],
        cancel: &CancellationToken,
    ) -> bool {
        match self
            .read_record(s, SETTINGS_PATH, MAX_SETTINGS_BYTES, cancel)
            .await
        {
            Ok(Some(bytes)) => parse_settings(&bytes, firmware).is_ok(),
            Ok(None) => has_reader_font_settings(settings),
            Err(_) => false,
        }
    }

    async fn initialize_settings_file(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        self.identity(s, cancel).await?;
        if self
            .read_record(s, SETTINGS_PATH, MAX_SETTINGS_BYTES, cancel)
            .await?
            .is_some()
        {
            return Err(settings_conflict());
        }
        // Stock firmware saves its in-memory configuration even without changes.
        let _ = send(
            self.client
                .post(format!("{}/api/settings", s.origin))
                .json(&json!({})),
            cancel,
        )
        .await;
        match self.read_system_settings(s, cancel).await {
            Ok(bytes) => {
                self.identity(s, cancel).await?;
                Ok(bytes)
            }
            Err(_) => {
                check(cancel)?;
                Err(Error::new(
                    "SETTINGS_FILE_INIT_UNVERIFIED",
                    "The reader did not provide the saved configuration. Preview again before applying.",
                ))
            }
        }
    }

    async fn restore_values(
        &self,
        s: &Status,
        backup_id: &str,
        firmware: Firmware,
        cancel: &CancellationToken,
    ) -> Result<Map<String, Value>> {
        let record = self
            .host
            .read(&format!("settings-backup-{backup_id}"))?
            .ok_or_else(|| {
                Error::new(
                    "SETTINGS_BACKUP_NOT_FOUND",
                    "This host has no verified settings backup with that ID",
                )
            })?;
        let record: BackupRecord = serde_json::from_value(record).map_err(|_| error())?;
        if s.device_id.as_deref() != Some(record.device_id.as_str())
            || s.version != record.version
            || s.device != record.model
        {
            return Err(Error::new(
                "SETTINGS_BACKUP_SCOPE",
                "A backup can only restore settings on its original device and firmware",
            ));
        }
        let bytes = files::read_export(&record.name, MAX_SETTINGS_BYTES, cancel)?;
        if files::digest(&bytes) != record.sha256 {
            return Err(Error::new(
                "SETTINGS_BACKUP_MISMATCH",
                "The local backup differs from its saved SHA-256",
            ));
        }
        let original = parse_settings(&bytes, firmware)?;
        let keys = ["language", "keyboardLayouts", "uiFontFamilyName"]
            .into_iter()
            .chain(FRONT_BUTTONS);
        Ok(keys
            .filter(|k| allowlisted(k, firmware, &s.device))
            .map(|k| (k.into(), original.get(k).cloned().unwrap_or(Value::Null)))
            .collect())
    }

    async fn system_patch(
        &self,
        s: &Status,
        original: &Map<String, Value>,
        patch: Map<String, Value>,
        firmware: Firmware,
        cancel: &CancellationToken,
    ) -> Result<(Map<String, Value>, Value)> {
        let mut new_settings = original.clone();
        let mut changes = Map::new();
        for (key, value) in patch {
            if !allowlisted(&key, firmware, &s.device) {
                return Err(Error::new(
                    "SETTINGS_KEY_UNSUPPORTED",
                    "The requested system setting is unavailable on this firmware",
                ));
            }
            let remove = value.is_null()
                || key == "keyboardLayouts" && value == 0
                || key == "uiFontFamilyName" && value == "";
            if !remove {
                let valid = match key.as_str() {
                    "language" => value
                        .as_str()
                        .is_some_and(|lang| BASE_LANGUAGES.contains(&lang)),
                    "keyboardLayouts" => value
                        .as_u64()
                        .is_some_and(|mask| mask <= 0x03ff && mask & 0x000f != 0),
                    "uiFontFamilyName" => {
                        let family = value
                            .as_str()
                            .filter(|family| family.len() <= 31)
                            .ok_or_else(|| {
                                Error::new(
                                    "SETTINGS_VALUE_UNSUPPORTED",
                                    "The UI font family name must fit within 31 bytes.",
                                )
                            })?;
                        self.font_list(s, cancel).await?.validate_ui_font(family)?;
                        true
                    }
                    _ => value.as_u64().is_some_and(|v| v <= 3),
                };
                if !valid {
                    return Err(Error::new(
                        "SETTINGS_VALUE_UNSUPPORTED",
                        format!("The requested value for {key} is unavailable on this firmware"),
                    ));
                }
            }
            let before = new_settings
                .get(&key)
                .filter(|v| v.is_string() || v.is_number())
                .cloned()
                .unwrap_or(Value::Null);
            let after = if remove { Value::Null } else { value };
            if before != after {
                changes.insert(key.clone(), json!({"previous":before,"requested":after}));
            }
            if remove {
                new_settings.remove(&key);
            } else {
                new_settings.insert(key, after);
            }
        }
        if FRONT_BUTTONS.iter().any(|k| changes.contains_key(*k)) {
            let mut seen = HashSet::new();
            for (index, key) in FRONT_BUTTONS.iter().enumerate() {
                let id = new_settings
                    .get(*key)
                    .and_then(Value::as_u64)
                    .unwrap_or(index as u64);
                if id > 3 || !seen.insert(id) {
                    return Err(Error::new(
                        "INVALID_BUTTON_MAPPING",
                        "The four logical buttons must use distinct physical buttons",
                    ));
                }
            }
        }
        Ok((new_settings, Value::Object(changes)))
    }

    pub(super) async fn update_system_settings(
        &self,
        s: &Status,
        args: &Value,
        ctx: &Context,
    ) -> Result {
        let cancel = &ctx.cancel;
        let Some(firmware @ (Firmware::Stock | Firmware::StockModern)) =
            self.file_transfer_firmware(s, cancel).await?
        else {
            return Err(Error::new(
                "SETTINGS_FILE_UNSUPPORTED",
                "Controlled system settings are available on supported stock CrossPoint releases",
            ));
        };
        let id = s.device_id.as_deref().ok_or_else(missing_id)?;
        let preview = flag(args, "preview", true);
        let _lock = (!preview)
            .then(|| self.host.lock_settings(id))
            .transpose()?;
        let pending = self.settings_pending(s)?;
        if !preview && pending {
            return Err(pending_restart());
        }
        let restore = args["backup_id"].as_str();
        if restore.is_some() && args.get("values").is_some() {
            return Err(error());
        }
        let source = self
            .read_record(s, SETTINGS_PATH, MAX_SETTINGS_BYTES, cancel)
            .await?;
        let base = files::digest(source.as_deref().unwrap_or_default());
        let original = if let Some(bytes) = &source {
            parse_settings(bytes, firmware)?
        } else if has_reader_font_settings(&self.settings(s, false, cancel).await?) {
            Map::new()
        } else {
            return Err(no_settings_file());
        };
        let patch = if let Some(backup_id) = restore {
            self.restore_values(s, backup_id, firmware, cancel).await?
        } else {
            args["values"].as_object().cloned().unwrap_or_default()
        };
        let (new_settings, changes) = self
            .system_patch(s, &original, patch.clone(), firmware, cancel)
            .await?;
        self.identity(s, cancel).await?;
        let mut data = json!({"preview_only":preview,"changes":changes,"current":exposed(&original,firmware,&s.device),
            "base_sha256":base,"pending_reboot":pending,"settings_path":SETTINGS_PATH,
            "settings_file_exists":source.is_some()});
        if allowlisted("language", firmware, &s.device) {
            data["language_codes"] = json!(BASE_LANGUAGES);
        }
        if preview {
            return Ok(completed(Some(s), data));
        }
        if !flag(args, "confirmed", false) {
            return Err(Error::new(
                "CONFIRMATION_REQUIRED",
                "Confirm the previewed settings, device, and backup operation",
            ));
        }
        if args["base_sha256"] != base {
            return Err(settings_conflict());
        }
        if changes.as_object().unwrap().is_empty() {
            return Ok(completed(Some(s), data));
        }
        boot_epoch(s)?;
        let (source, new_settings) = match source {
            Some(bytes) => (bytes, new_settings),
            None => {
                let bytes = self.initialize_settings_file(s, cancel).await?;
                let original = parse_settings(&bytes, firmware)?;
                let (new_settings, actual_changes) = self
                    .system_patch(s, &original, patch, firmware, cancel)
                    .await?;
                data["settings_file_initialized"] = json!(true);
                data["current"] = exposed(&original, firmware, &s.device);
                data["changes"] = actual_changes;
                if data["changes"].as_object().is_some_and(Map::is_empty) {
                    return Ok(completed(Some(s), data));
                }
                (bytes, new_settings)
            }
        };
        let base = files::digest(&source);
        let bytes = (serde_json::to_string_pretty(&new_settings).unwrap() + "\n").into_bytes();
        if bytes.len() > MAX_SETTINGS_BYTES {
            return Err(error());
        }
        let digest = files::digest(&bytes);
        let backup_id = Uuid::new_v4();
        let backup_name = format!("settings-{backup_id}.json");
        data["backup"] = files::export(&backup_name, &source, cancel)?;
        data["backup_id"] = json!(backup_id.to_string());
        self.host.save(
            &format!("settings-backup-{backup_id}"),
            &json!({
                "device_id":id,"version":s.version,"model":s.device,"name":backup_name,"sha256":base
            }),
        )?;
        if files::digest(&self.read_system_settings(s, cancel).await?) != base {
            return Ok(Error::new(
                "SETTINGS_FILE_CONFLICT",
                "The settings changed while preparing the backup",
            )
            .annotate(completed(Some(s), data)));
        }
        let observed = self
            .status(&s.origin, Duration::from_secs(15), cancel)
            .await?;
        if observed.device_id.as_deref() != Some(id)
            || observed.device != s.device
            || observed.version != s.version
        {
            return Err(Error::new(
                "DEVICE_CHANGED",
                "The reader identity or firmware changed since the preview",
            ));
        }
        let epoch = boot_epoch(&observed)?;
        check(cancel)?;
        let pending_key = format!("pending-settings-{id}");
        self.host.save(
            &pending_key,
            &json!({"boot_epoch":epoch,"expected_sha256":digest}),
        )?;
        let size = bytes.len();
        let request = self
            .client
            .post(format!("{}/upload", s.origin))
            .query(&[("path", "/.crosspoint"), ("overwrite", "1")]);
        let response = post_file(request, "settings.json", bytes, None, ctx, 0, size).await;
        ctx.phase(super::Phase::Verifying);
        let rejected = response.is_ok_and(|reply| !reply.status().is_success());
        if self
            .verify(s, SETTINGS_PATH, size, &digest, cancel)
            .await
            .is_ok()
            && self.identity(s, cancel).await.is_ok()
        {
            data["verified"] = json!(true);
            data["pending_reboot"] = json!(true);
            data["sha256"] = json!(digest);
            return Ok(completed(Some(s), data));
        }
        if rejected
            && self
                .read_system_settings(s, cancel)
                .await
                .is_ok_and(|bytes| files::digest(&bytes) == base)
            && self.identity(s, cancel).await.is_ok()
        {
            self.host.save(&pending_key, &Value::Null)?;
            return Ok(Error::new(
                "SETTINGS_FILE_WRITE_REJECTED",
                "The reader left its original settings file in place",
            )
            .annotate(completed(Some(s), data)));
        }
        data["pending_reboot"] = json!(true);
        Ok(Error::unknown(
            "SETTINGS_FILE_WRITE_UNVERIFIED",
            "Check the settings file and its saved backup before retrying",
        )
        .annotate(completed(Some(s), data)))
    }
}
