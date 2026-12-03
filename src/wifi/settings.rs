use super::*;

const PUBLIC: &[&str] = &[
    "sleepTimeoutMinutes",
    "refreshFrequency",
    "screenInverted",
    "fontFamily",
    "fontSize",
    "lineHeight",
    "wordSpacing",
    "characterSpacing",
    "screenMargin",
    "paragraphAlignment",
    "embeddedStyle",
    "focusReadingEnabled",
    "hyphenationEnabled",
    "orientation",
    "extraParagraphSpacing",
    "paragraphIndentSpaces",
    "textAntiAliasing",
    "imageRendering",
    "readerMenuStyle",
    "statusBarChapterPageCount",
    "statusBarBookProgressPercentage",
    "statusBarProgressBar",
    "statusBarProgressBarThickness",
    "statusBarTitle",
    "statusBarBattery",
    "xtcStatusBarMode",
    "statusBarClock",
    "clockFormat",
    "vocabularyHistoryEnabled",
    "libraryRecentOpenedOnly",
    "showFileExtensions",
    "sideButtonFollowOrientation",
    "koSyncOnSleep",
];

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Kind {
    Toggle,
    Enum { options: Vec<String> },
    Value { min: i64, max: i64, step: i64 },
}
#[derive(Deserialize, Serialize)]
pub(super) struct Setting {
    pub key: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    pub value: i64,
    #[serde(flatten)]
    kind: Kind,
}

impl Setting {
    pub(super) fn valid(&self, internal: bool) -> bool {
        (PUBLIC.contains(&self.key.as_str())
            || internal && matches!(self.key.as_str(), "sleepScreen" | "dictionaryName"))
            && match &self.kind {
                Kind::Toggle => matches!(self.value, 0 | 1),
                Kind::Enum { options } => options.len() <= 512,
                Kind::Value { step, .. } => *step > 0,
            }
    }

    pub(super) fn observed(&self) -> Option<Value> {
        match &self.kind {
            Kind::Toggle => Some(json!(self.value == 1)),
            Kind::Enum { options } => options
                .get(usize::try_from(self.value).ok()?)
                .filter(|label| {
                    !label.is_empty() && options.iter().filter(|&x| x == *label).count() == 1
                })
                .map(|v| json!(v)),
            Kind::Value { .. } => Some(json!(self.value)),
        }
    }

    pub(super) fn enum_matches(&self, value: &str) -> usize {
        match &self.kind {
            Kind::Enum { options } => options
                .iter()
                .skip(1)
                .filter(|v| v.eq_ignore_ascii_case(value))
                .count(),
            _ => 0,
        }
    }

    pub(super) fn wire(&self, value: &Value) -> Option<i64> {
        match &self.kind {
            Kind::Toggle => value.as_bool().map(i64::from),
            Kind::Enum { options } => {
                let label = value.as_str()?;
                let mut matches = options.iter().enumerate().filter(|(_, v)| *v == label);
                let (index, _) = matches.next()?;
                matches.next().is_none().then_some(index as i64)
            }
            Kind::Value { min, max, step } => value.as_i64().filter(|v| {
                v >= min && v <= max && (i128::from(*v) - i128::from(*min)) % i128::from(*step) == 0
            }),
        }
    }
}

pub(super) fn sleep_mode(s: &Setting) -> bool {
    s.key == "sleepScreen" && matches!(&s.kind, Kind::Enum{options} if options.len() == 9)
}

pub(super) fn ink_sleep_mode(s: &Setting) -> bool {
    s.key == "sleepScreen"
        && matches!(&s.kind, Kind::Enum{options} if (11..=13).contains(&options.len()))
}

pub(super) fn snapshot(settings: &[Setting]) -> Value {
    Value::Object(
        settings
            .iter()
            .filter_map(|s| Some((s.key.clone(), s.observed()?)))
            .collect(),
    )
}
fn value_of(settings: &[Setting], key: &str) -> Option<Value> {
    settings
        .iter()
        .find(|s| s.key == key)
        .and_then(Setting::observed)
}

impl Wifi {
    pub(super) async fn settings(
        &self,
        status: &Status,
        internal: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Setting>> {
        let response = send(
            self.client.get(format!("{}/api/settings", status.origin)),
            cancel,
        )
        .await?;
        if !response.status().is_success() {
            return Err(Error::new(
                "SETTINGS_UNAVAILABLE",
                "The reader did not provide public settings",
            ));
        }
        let entries: Vec<Value> =
            read_json(response, 512 * 1024, "SETTINGS_UNAVAILABLE", cancel).await?;
        let mut seen = HashSet::new();
        let mut duplicates = HashSet::new();
        let settings: Vec<Setting> = entries
            .into_iter()
            .filter_map(|value| serde_json::from_value::<Setting>(value).ok())
            .filter(|s| s.valid(internal))
            .filter(|s| {
                if seen.insert(s.key.clone()) {
                    true
                } else {
                    duplicates.insert(s.key.clone());
                    false
                }
            })
            .collect();
        Ok(settings
            .into_iter()
            .filter(|s| !duplicates.contains(&s.key))
            .collect())
    }

    pub(super) async fn post_settings(
        &self,
        status: &Status,
        values: &Value,
        cancel: &CancellationToken,
    ) -> Result<Vec<Setting>> {
        let _lock = self
            .host
            .lock_settings(status.device_id.as_deref().ok_or_else(missing_id)?)?;
        if self.settings_pending(status)? {
            return Err(Error::new(
                "SETTINGS_REBOOT_PENDING",
                "Exit File Transfer and reconnect after the reader restarts before writing any more settings",
            ));
        }
        self.identity(status, cancel).await?;
        let verified = async {
            let response = send(
                self.client
                    .post(format!("{}/api/settings", status.origin))
                    .json(values),
                cancel,
            )
            .await?;
            if !response.status().is_success() {
                return Err(unavailable());
            }
            let settings = self.settings(status, true, cancel).await?;
            self.identity(status, cancel).await?;
            Ok(settings)
        }
        .await;
        verified.map_err(|_| {
            Error::unknown("SETTINGS_UNVERIFIED", "Could not verify submitted settings")
        })
    }

    pub(super) async fn update_settings(
        &self,
        status: &Status,
        values: &Value,
        baseline: &Value,
        preview: bool,
        cancel: &CancellationToken,
    ) -> Result {
        if !preview && status.device_id.is_none() {
            return Err(missing_id());
        }
        let mut settings = self.settings(status, false, cancel).await?;
        if let Some(baseline) = baseline.as_object() {
            for (key, value) in baseline {
                if value_of(&settings, key).as_ref() != Some(value) {
                    return Err(Error::new(
                        "SETTINGS_CONFLICT",
                        "Settings changed since the baseline snapshot",
                    ));
                }
            }
        }
        let values = values.as_object().expect("validated settings object");
        let mut changes = json!({});
        for (key, requested) in values {
            let mut change = json!({"requested":requested,"state":"not_attempted"});
            let current = value_of(&settings, key);
            optional(&mut change, "previous", current.as_ref());
            optional(&mut change, "current", current.as_ref());
            changes[key] = change;
        }
        let font_changed = values
            .get("fontFamily")
            .is_some_and(|value| value_of(&settings, "fontFamily").as_ref() != Some(value));
        let groups: &[bool] = if font_changed {
            &[true, false]
        } else {
            &[false]
        };
        for &font_group in groups {
            let mut writes = serde_json::Map::new();
            for (key, value) in values {
                if font_changed && (key == "fontFamily") != font_group {
                    continue;
                }
                let wire = settings
                    .iter()
                    .find(|entry| entry.key == *key)
                    .and_then(|entry| entry.wire(value));
                let state = if key == "fontSize" && font_changed && preview {
                    "depends_on_font"
                } else if key == "fontSize"
                    && font_changed
                    && changes["fontFamily"]["state"] != "applied"
                    || wire.is_none()
                {
                    "unavailable"
                } else if value_of(&settings, key).as_ref() == Some(value) {
                    "unchanged"
                } else if preview {
                    "ready"
                } else {
                    writes.insert(key.clone(), json!(wire));
                    continue;
                };
                changes[key]["state"] = json!(state);
            }
            if writes.is_empty() {
                continue;
            }
            let keys: Vec<_> = writes.keys().cloned().collect();
            match self
                .post_settings(status, &Value::Object(writes), cancel)
                .await
            {
                Ok(updated) => settings = updated,
                Err(error) => {
                    for key in keys {
                        changes[key]["state"] = json!(if error.state == "unknown" {
                            "unknown"
                        } else {
                            "not_attempted"
                        });
                    }
                    return Ok(error.annotate(completed(
                        Some(status),
                        json!({"changes":changes,"preview":preview}),
                    )));
                }
            }
            for key in keys {
                let current = value_of(&settings, &key);
                let change = changes[&key].as_object_mut().unwrap();
                let state = if change.get("requested") == current.as_ref() {
                    "applied"
                } else {
                    "mismatch"
                };
                match current {
                    Some(current) => {
                        change.insert("current".into(), current);
                    }
                    None => {
                        change.remove("current");
                    }
                }
                change.insert("state".into(), json!(state));
            }
        }
        let partial = !preview
            && changes
                .as_object()
                .unwrap()
                .values()
                .any(|change| matches!(text(change, "state"), "unavailable" | "mismatch"));
        let result = completed(Some(status), json!({"changes":changes,"preview":preview}));
        Ok(if partial {
            Error::new(
                "SETTINGS_PARTIAL",
                "Some requested settings could not be verified",
            )
            .annotate(result)
        } else {
            result
        })
    }

    pub(super) async fn save_profile(
        &self,
        status: &Status,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let name = text(args, "name");
        let mut settings = self.settings(status, false, cancel).await?;
        if status.device_id.is_some() {
            self.identity(status, cancel).await?;
        }
        if let Some(keys) = args["keys"].as_array() {
            settings.retain(|setting| keys.iter().any(|key| key == &setting.key));
        }
        let values = snapshot(&settings);
        if values.as_object().unwrap().is_empty() {
            return Err(Error::new(
                "SETTINGS_UNAVAILABLE",
                "No requested settings could be saved",
            ));
        }
        let profile = json!({"model":status.device,"firmware":status.version,"values":values});
        let mut exported = None;
        if let Some(path) = args["export_name"].as_str() {
            let bytes = serde_json::to_string_pretty(&profile).unwrap() + "\n";
            exported = Some(files::export(path, bytes.as_bytes(), cancel)?);
        }
        check(cancel)?;
        self.host.save(&format!("profile-{name}"), &profile)?;
        let mut data = profile;
        data["name"] = json!(name);
        optional(&mut data, "exported", exported);
        Ok(completed(Some(status), data))
    }

    pub(super) async fn apply_profile(&self, args: &Value, ctx: &super::Context) -> Result {
        let cancel = &ctx.cancel;
        let name = text(args, "name");
        let profile = self
            .host
            .read(&format!("profile-{name}"))?
            .ok_or_else(|| Error::new("PROFILE_NOT_FOUND", "The reading profile does not exist"))?;
        let valid = profile["model"].is_string()
            && profile["firmware"].is_string()
            && profile["values"].as_object().is_some_and(|values| {
                values.iter().all(|(key, v)| {
                    PUBLIC.contains(&key.as_str())
                        && (v.is_boolean()
                            || v.as_i64()
                                .is_some_and(|x| x.unsigned_abs() <= 9007199254740991)
                            || v.as_str()
                                .is_some_and(|s| (1..=160).contains(&s.chars().count())))
                })
            });
        if !valid {
            return Err(Error::new(
                "STATE_INVALID",
                "Could not read the local reader state",
            ));
        }
        let status = self.connect(ctx).await?;
        self.update_settings(
            &status,
            &profile["values"],
            &Value::Null,
            flag(args, "preview", false),
            cancel,
        )
        .await
    }
}
