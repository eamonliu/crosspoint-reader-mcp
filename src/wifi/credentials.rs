use super::*;
use reqwest::Url;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Wifi,
    Opds,
}

impl Kind {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Opds => "opds",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Wifi => "networks",
            Self::Opds => "servers",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    index: u32,
    has_password: bool,
    ssid: Option<String>,
    is_last_connected: Option<bool>,
    name: Option<String>,
    url: Option<String>,
    username: Option<String>,
    download_folder: Option<String>,
    filename_format: Option<String>,
    use_server_filename: Option<bool>,
    #[serde(default)]
    headers: Vec<Header>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    name: String,
    has_value: bool,
}

fn public_url(value: &str) -> Option<String> {
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

impl Record {
    fn summary(&self, kind: Kind) -> Value {
        let public = match kind {
            Kind::Wifi => json!({"ssid":self.ssid,"is_last_connected":self.is_last_connected}),
            Kind::Opds => {
                let headers: Vec<_> = self
                    .headers
                    .iter()
                    .filter(|h| !h.name.is_empty())
                    .map(|h| json!({"name":h.name,"has_value":h.has_value}))
                    .collect();
                let mut row = json!({"name":self.name,"url":self.url.as_deref().and_then(public_url),
                    "username":self.username,"headers":headers});
                optional(&mut row, "download_folder", self.download_folder.as_deref());
                optional(&mut row, "filename_format", self.filename_format.as_deref());
                optional(&mut row, "use_server_filename", self.use_server_filename);
                row
            }
        };
        let mut result = public;
        result["index"] = json!(self.index);
        result["has_password"] = json!(self.has_password);
        result
    }
}

fn invalid() -> Error {
    Error::new(
        "INVALID_CREDENTIAL_ACTION",
        "Use add with new values or update/delete with the index and revision from a fresh list",
    )
}

fn conflict() -> Error {
    Error::new(
        "CREDENTIAL_CONFLICT",
        "The saved records changed. Refresh the list before trying again",
    )
}

fn clean(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes && !value.chars().any(char::is_control)
}

impl Wifi {
    fn network_data(&self, s: &Status, kind: Kind, records: &[Record]) -> Value {
        let rows: Vec<_> = records.iter().map(|r| r.summary(kind)).collect();
        let stored_urls: Vec<_> = records.iter().map(|r| r.url.as_deref()).collect();
        // Include raw URLs in the session-specific revision so a change to a redacted query still invalidates a selection.
        let snapshot = json!([
            self.revision_salt.as_bytes(),
            s.device_id,
            s.origin,
            kind.endpoint(),
            rows,
            stored_urls
        ]);
        let revision = files::digest(&serde_json::to_vec(&snapshot).expect("JSON values"));
        json!({(kind.key()):rows,"revision":revision})
    }

    async fn records(
        &self,
        s: &Status,
        kind: Kind,
        cancel: &CancellationToken,
    ) -> Result<Vec<Record>> {
        let error = || {
            Error::new(
                "CREDENTIALS_UNAVAILABLE",
                "The reader did not return a valid saved configuration list",
            )
        };
        let request = self
            .client
            .get(format!("{}/api/{}", s.origin, kind.endpoint()));
        let response = send(request, cancel).await?;
        if !response.status().is_success() {
            return Err(error());
        }
        let records: Vec<Record> =
            read_json(response, 65536, "CREDENTIALS_UNAVAILABLE", cancel).await?;
        let mut seen = HashSet::new();
        if records.len() > 128
            || records.iter().any(|r| {
                !seen.insert(r.index)
                    || r.index > i32::MAX as u32
                    || match kind {
                        Kind::Wifi => {
                            r.ssid.as_deref().is_none_or(str::is_empty)
                                || r.is_last_connected.is_none()
                        }
                        Kind::Opds => r.name.is_none() || r.url.is_none() || r.username.is_none(),
                    }
            })
        {
            return Err(error());
        }
        Ok(records)
    }

    pub(super) async fn credential_capabilities(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> (bool, bool) {
        let (wifi, opds) = tokio::join!(
            self.records(s, Kind::Wifi, cancel),
            self.records(s, Kind::Opds, cancel)
        );
        (wifi.is_ok(), opds.is_ok())
    }

    pub(super) async fn list_credentials(
        &self,
        s: &Status,
        kind: Kind,
        cancel: &CancellationToken,
    ) -> Result {
        let items = self.records(s, kind, cancel).await?;
        if s.device_id.is_some() {
            self.identity(s, cancel).await?;
        }
        Ok(completed(Some(s), self.network_data(s, kind, &items)))
    }

    pub(super) async fn manage_credentials(
        &self,
        s: &Status,
        kind: Kind,
        args: &Value,
        ctx: &Context,
    ) -> Result {
        let cancel = &ctx.cancel;
        let action = text(args, "action");
        let deleting = action == "delete";
        let adding = action == "add";
        let index = args["index"].as_u64();
        let snapshot = args["revision"].as_str();
        let password_path = args["password_path"].as_str();
        let clear = flag(args, "clear_password", false);
        if adding && (index.is_some() || snapshot.is_some() || clear)
            || !adding && (index.is_none() || snapshot.is_none())
            || clear && password_path.is_some()
            || deleting
                && [
                    "ssid",
                    "name",
                    "url",
                    "username",
                    "password_path",
                    "clear_password",
                ]
                .iter()
                .any(|key| args.get(key).is_some())
        {
            return Err(invalid());
        }
        if (deleting || clear) && !flag(args, "confirmed", false) {
            return Err(Error::new(
                "CONFIRMATION_REQUIRED",
                "Confirm deletion or password clearing for this saved record",
            ));
        }
        if s.device_id.is_none() {
            return Err(missing_id());
        }
        let before = self.records(s, kind, cancel).await?;
        let initial = self.network_data(s, kind, &before);
        if snapshot.is_some_and(|token| initial["revision"] != token) {
            return Err(conflict());
        }
        let old = if let Some(index) = index {
            Some(
                before
                    .iter()
                    .find(|r| u64::from(r.index) == index)
                    .ok_or_else(conflict)?,
            )
        } else {
            None
        };
        let mut body = json!({});
        optional(&mut body, "index", index);
        if !deleting {
            match kind {
                Kind::Wifi => {
                    let ssid = args["ssid"]
                        .as_str()
                        .or_else(|| old.and_then(|r| r.ssid.as_deref()))
                        .ok_or_else(invalid)?;
                    if !clean(ssid, 32) || ssid.is_empty() {
                        return Err(Error::new(
                            "INVALID_SSID",
                            "Use a nonempty SSID of at most 32 bytes",
                        ));
                    }
                    if old.is_some_and(|r| r.ssid.as_deref() != Some(ssid)) {
                        return Err(Error::new(
                            "SSID_CHANGE_UNSUPPORTED",
                            "Add the new SSID separately before removing the old saved network",
                        ));
                    }
                    if adding && before.iter().any(|r| r.ssid.as_deref() == Some(ssid)) {
                        return Err(conflict());
                    }
                    body["ssid"] = json!(ssid);
                }
                Kind::Opds => {
                    let name = args["name"]
                        .as_str()
                        .or_else(|| old.and_then(|r| r.name.as_deref()))
                        .ok_or_else(invalid)?;
                    let url = args["url"]
                        .as_str()
                        .or_else(|| old.and_then(|r| r.url.as_deref()))
                        .ok_or_else(invalid)?;
                    let username = args["username"]
                        .as_str()
                        .or_else(|| old.and_then(|r| r.username.as_deref()))
                        .unwrap_or("");
                    if let Some(url) = args["url"].as_str() {
                        let parsed = Url::parse(url).map_err(|_| invalid())?;
                        if !parsed.username().is_empty()
                            || parsed.password().is_some()
                            || public_url(url).is_none()
                        {
                            return Err(Error::new(
                                "INVALID_OPDS_URL",
                                "Use an HTTP or HTTPS URL without embedded credentials",
                            ));
                        }
                    }
                    if name.trim().is_empty()
                        || !clean(name, 96)
                        || !clean(url, 280)
                        || !clean(username, 96)
                    {
                        return Err(invalid());
                    }
                    if before.iter().any(|r| {
                        Some(u64::from(r.index)) != index
                            && r.name.as_deref() == Some(name)
                            && r.url.as_deref() == Some(url)
                    }) {
                        return Err(conflict());
                    }
                    body["name"] = json!(name);
                    body["url"] = json!(url);
                    body["username"] = json!(username);
                    // Omitting the headers field keeps every existing custom header slot on the reader.
                }
            }
            if let Some(path) = password_path {
                let input = load_source(path, "credentials", cancel).await?;
                let bad = || {
                    Error::new(
                        "INVALID_PASSWORD_FILE",
                        "Use one valid UTF-8 password in an authorized text file",
                    )
                };
                let value = std::str::from_utf8(&input.bytes).map_err(|_| bad())?;
                let password = value
                    .strip_suffix("\r\n")
                    .or_else(|| value.strip_suffix('\n'))
                    .unwrap_or(value);
                if password.is_empty()
                    || !clean(password, 256)
                    || matches!(kind, Kind::Wifi)
                        && !((8..=63).contains(&password.len())
                            || password.len() == 64
                                && password.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    return Err(bad());
                }
                body["password"] = json!(password);
            } else if clear {
                body["password"] = json!("");
            }
        }
        self.identity(s, cancel).await?;
        let latest = self.records(s, kind, cancel).await?;
        if self.network_data(s, kind, &latest)["revision"] != initial["revision"] {
            return Err(conflict());
        }
        check(cancel)?;
        let route = format!(
            "{}/api/{}{}",
            s.origin,
            kind.endpoint(),
            if deleting { "/delete" } else { "" }
        );
        let submitted = send(self.client.post(route).json(&body), cancel).await;
        let acknowledged = submitted.is_ok_and(|response| response.status().is_success());
        let verified = async {
            self.identity(s, cancel).await?;
            let after = self.records(s, kind, cancel).await?;
            let expected_count = if adding {
                before.len() + 1
            } else if deleting {
                before.len() - 1
            } else {
                before.len()
            };
            let password = if clear {
                false
            } else {
                password_path.is_some() || old.is_some_and(|r| r.has_password)
            };
            let matches = if deleting {
                let old = old.expect("deletion requires an existing record");
                let same = |r: &&Record| match kind {
                    Kind::Wifi => r.ssid == old.ssid,
                    Kind::Opds => {
                        r.name == old.name && r.url == old.url && r.username == old.username
                    }
                };
                before.iter().filter(same).count() == after.iter().filter(same).count() + 1
            } else {
                after.iter().any(|r| {
                    r.has_password == password
                        && match kind {
                            Kind::Wifi => r.ssid.as_deref() == body["ssid"].as_str(),
                            Kind::Opds => {
                                (adding || Some(u64::from(r.index)) == index)
                                    && r.name.as_deref() == body["name"].as_str()
                                    && r.url.as_deref() == body["url"].as_str()
                                    && r.username.as_deref() == body["username"].as_str()
                                    && old.is_none_or(|o| {
                                        r.summary(kind)["headers"] == o.summary(kind)["headers"]
                                            && r.download_folder == o.download_folder
                                            && r.filename_format == o.filename_format
                                            && r.use_server_filename == o.use_server_filename
                                    })
                            }
                        }
                })
            };
            Ok((
                self.network_data(s, kind, &after),
                matches && after.len() == expected_count,
            ))
        }
        .await;
        let (mut data, matches) = verified.unwrap_or_else(|_: Error| (json!({}), false));
        data["action"] = json!(action);
        data["verified"] = json!(matches && acknowledged);
        data["password_presence_only"] = json!(!deleting);
        let result = completed(Some(s), data);
        if !matches || !acknowledged {
            return Ok(Error::unknown(
                "CREDENTIAL_WRITE_UNVERIFIED",
                "Refresh the saved list and check the reader before retrying the change",
            )
            .annotate(result));
        }
        Ok(result)
    }
}
