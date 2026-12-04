mod assets;
mod board;
mod credentials;
mod dictionary;
mod discovery;
mod firmware;
mod library;
mod observations;
mod overlay;
mod reading;
mod settings;
mod system_settings;

use crate::{
    files::{self, HostState, Source},
    mcp::Context,
    model::{self, Error, Result, cancellable, check, flag, text},
};
use bytes::Bytes;
use crosspoint_desktop_status::{Device, Phase, Reachability};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const HOST: &str = "crosspoint.local";
const GUIDE: &str = "On the reader, open File Transfer → Join a Network and leave that screen open. Put the computer on the same local network with internet access for the AI client. Check that the VPN, firewall and router allow local discovery (mDNS UDP 5353 and CrossPoint UDP 8134) and that guest or client isolation is off. Open the IP address shown on the reader to verify File Transfer. If discovery still fails, set CROSSPIONT_WIFI_ADDRESS to that address.";
const TRANSFER: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    #[serde(skip)]
    origin: String,
    #[serde(skip)]
    observed_at_unix: i64,
    firmware_family: String,
    version: String,
    device: String,
    device_id: Option<String>,
    ip: Option<String>,
    mode: String,
    rssi: Option<serde_json::Number>,
    uptime: Option<serde_json::Number>,
    free_heap: Option<serde_json::Number>,
    #[serde(default)]
    embedded_fonts: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    size: usize,
    is_directory: bool,
}

pub struct Wifi {
    client: Client,
    host: HostState,
    fixed: Option<SocketAddr>,
    scans: HashMap<String, library::Scan>,
    plans: HashMap<String, library::Plan>,
    revision_salt: Uuid,
}

fn no_reader() -> Error {
    Error::new(
        "NO_DEVICE_FOUND",
        format!("No reader responded to the local connection check. {GUIDE}"),
    )
}
fn unavailable() -> Error {
    Error::new(
        "WIFI_UNAVAILABLE",
        format!("The reader became unreachable. {GUIDE}"),
    )
}
fn missing_id() -> Error {
    Error::new(
        "IDENTITY_UNAVAILABLE",
        "The reader did not report a stable identity",
    )
}
fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn optional(value: &mut Value, key: &str, entry: Option<impl Serialize>) {
    if let Some(entry) = entry {
        value[key] = json!(entry);
    }
}
fn completed(status: Option<&Status>, data: Value) -> Value {
    let mut result =
        json!({"state":"completed","code":0,"message":"OK","transport":"wifi","data":data});
    optional(
        &mut result,
        "device_id",
        status.and_then(|s| s.device_id.as_deref()),
    );
    result
}

async fn send(request: RequestBuilder, cancel: &CancellationToken) -> Result<Response> {
    cancellable(cancel, async {
        request.send().await.map_err(|_| unavailable())
    })
    .await
}

async fn read_body(
    mut response: Response,
    limit: usize,
    code: &str,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(chunk) = cancellable(cancel, async {
        response.chunk().await.map_err(|_| unavailable())
    })
    .await?
    {
        if chunk.len() > limit - data.len() {
            return Err(Error::new(
                code,
                "The reader response exceeds its size limit",
            ));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn read_json<T: DeserializeOwned>(
    response: Response,
    limit: usize,
    code: &str,
    cancel: &CancellationToken,
) -> Result<T> {
    let data = read_body(response, limit, "WIFI_RESPONSE_TOO_LARGE", cancel).await?;
    serde_json::from_slice(&data).map_err(|_| Error::new(code, "The reader returned invalid JSON"))
}

impl Wifi {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| unavailable())?;
        // A fixed IPv4 endpoint is optional for networks without working mDNS and for local tests.
        let fixed = model::config("WIFI_ADDRESS")
            .map(|value| {
                value
                    .parse::<std::net::Ipv4Addr>()
                    .map(|ip| SocketAddr::from((ip, 80)))
                    .or_else(|_| value.parse::<SocketAddr>())
                    .ok()
                    .filter(SocketAddr::is_ipv4)
                    .ok_or_else(|| {
                        Error::new(
                            "INVALID_ADDRESS",
                            "Set CROSSPIONT_WIFI_ADDRESS to an IPv4 address or IPv4:port",
                        )
                    })
            })
            .transpose()?;
        Ok(Self {
            client,
            fixed,
            host: HostState::new(),
            scans: HashMap::new(),
            plans: HashMap::new(),
            revision_salt: Uuid::new_v4(),
        })
    }

    async fn find(&self, cancel: &CancellationToken) -> Result<Vec<Status>> {
        let addresses = if let Some(addr) = self.fixed {
            vec![addr]
        } else {
            cancellable(cancel, async { Ok(discovery::addresses().await) }).await?
        };
        let readers =
            futures_util::future::join_all(addresses.into_iter().map(|addr| async move {
                self.status(
                    &format!("http://{addr}"),
                    Duration::from_millis(1800),
                    cancel,
                )
                .await
                .ok()
            }))
            .await;
        check(cancel)?;
        Ok(readers.into_iter().flatten().collect())
    }

    async fn status(
        &self,
        origin: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Status> {
        let response = send(
            self.client
                .get(format!("{origin}/api/status"))
                .query(&[("plugin", "cp-link-mcp")])
                .timeout(timeout),
            cancel,
        )
        .await?;
        if !response.status().is_success() {
            return Err(unavailable());
        }
        let mut status: Status = read_json(response, 16384, "UNSUPPORTED", cancel).await?;
        if status.firmware_family != "crosspoint"
            || status.mode != "STA"
            || status.device.is_empty()
            || status.version.is_empty()
            || status.device_id.as_deref().is_some_and(|id| !valid_id(id))
        {
            return Err(Error::new(
                "UNSUPPORTED",
                "The endpoint did not report CrossPoint File Transfer on an existing Wi-Fi network",
            ));
        }
        status.origin = origin.into();
        status.observed_at_unix = time::OffsetDateTime::now_utc().unix_timestamp();
        Ok(status)
    }

    fn observe_reader(&self, ctx: &Context, status: &Status, alias: Option<&str>) {
        if ctx.desktop.is_none() {
            return;
        }
        let alias = alias.map(str::to_owned).or_else(|| {
            status
                .device_id
                .as_deref()
                .and_then(|id| self.alias(id).ok().flatten())
        });
        ctx.observe(Device::new(
            Reachability::Reachable,
            alias.as_deref().unwrap_or(&status.device),
            status.device_id.as_deref(),
            None,
        ));
    }

    pub fn observe_error(&self, ctx: &Context, code: &str) {
        if ctx.desktop.is_none() {
            return;
        }
        let reachability = match code {
            "NO_DEVICE_FOUND" => Reachability::NotFound,
            "SELECTED_DEVICE_NOT_FOUND" => Reachability::SelectedMissing,
            "WIFI_UNAVAILABLE" | "DEVICE_CHANGED" => Reachability::Unreachable,
            _ => return,
        };
        ctx.observe(Device::new(reachability, "", None, None));
    }

    fn reader_choice(&self, readers: &[Status]) -> Result<usize> {
        let selected = self.host.read("selected")?;
        let id = selected
            .as_ref()
            .map(|item| {
                item["id"]
                    .as_str()
                    .filter(|id| valid_id(id) && id.bytes().all(|b| !b.is_ascii_uppercase()))
                    .ok_or_else(|| {
                        Error::new("STATE_INVALID", "Could not read the local reader state")
                    })
            })
            .transpose()?;
        if readers.is_empty() {
            return Err(no_reader());
        }
        let mut matches = readers
            .iter()
            .enumerate()
            .filter(|(_, s)| id.is_none() || s.device_id.as_deref() == id);
        let (index, _) = matches.next().ok_or_else(|| Error::new("SELECTED_DEVICE_NOT_FOUND",
            format!("The selected reader was not found. Use epaper_discover_devices and epaper_select_device to choose another reader. {GUIDE}")))?;
        if matches.next().is_some() {
            return Err(Error::new(
                "MULTIPLE_DEVICES",
                "Use epaper_discover_devices and epaper_select_device to choose one reader",
            ));
        }
        Ok(index)
    }

    async fn connect(&self, ctx: &Context) -> Result<Status> {
        let mut readers = self.find(&ctx.cancel).await?;
        let index = match self.reader_choice(&readers) {
            Ok(index) => index,
            Err(error) => {
                if error.code == "MULTIPLE_DEVICES" {
                    ctx.observe(Device::new(
                        Reachability::Multiple,
                        "",
                        None,
                        Some(readers.len() as u8),
                    ));
                }
                return Err(error);
            }
        };
        let status = readers.swap_remove(index);
        self.observe_reader(ctx, &status, None);
        Ok(status)
    }

    async fn identity(&self, s: &Status, cancel: &CancellationToken) -> Result<()> {
        let id = s.device_id.as_ref().ok_or_else(missing_id)?;
        if self
            .status(&s.origin, Duration::from_secs(15), cancel)
            .await?
            .device_id
            .as_ref()
            != Some(id)
        {
            return Err(Error::new(
                "DEVICE_CHANGED",
                "The reader identity has changed",
            ));
        }
        Ok(())
    }

    fn alias(&self, id: &str) -> Result<Option<String>> {
        self.host
            .read(&format!("alias-{id}"))?
            .map(|v| {
                v.as_str()
                    .filter(|s| (1..=64).contains(&s.chars().count()))
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        Error::new("STATE_INVALID", "Could not read the local reader state")
                    })
            })
            .transpose()
    }

    async fn discover(&self, ctx: &Context) -> Result {
        let readers = self.find(&ctx.cancel).await?;
        let mut devices = Vec::with_capacity(readers.len());
        for s in &readers {
            let mut device =
                json!({"hostname":HOST,"ip":endpoint_ip(s),"model":s.device,"firmware":s.version});
            if let Some(id) = &s.device_id {
                device["device_id"] = json!(id);
                optional(&mut device, "alias", self.alias(id)?);
            }
            devices.push(device);
        }
        let selection = match self.reader_choice(&readers) {
            Ok(index) => {
                self.observe_reader(ctx, &readers[index], devices[index]["alias"].as_str());
                json!({"state":"ready","device_index":index})
            }
            Err(error) => {
                let state = match error.code.as_str() {
                    "NO_DEVICE_FOUND" => "not_found",
                    "MULTIPLE_DEVICES" => {
                        ctx.observe(Device::new(
                            Reachability::Multiple,
                            "",
                            None,
                            Some(readers.len() as u8),
                        ));
                        "multiple"
                    }
                    "SELECTED_DEVICE_NOT_FOUND" => {
                        ctx.observe(Device::new(Reachability::SelectedMissing, "", None, None));
                        "selected_missing"
                    }
                    _ => "unavailable",
                };
                json!({"state":state})
            }
        };
        let result = completed(None, json!({"devices":devices,"selection":selection}));
        Ok(if devices.is_empty() {
            no_reader().annotate(result)
        } else {
            result
        })
    }

    async fn select(&self, id: &str, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let readers = self.find(cancel).await?;
        if readers.is_empty() {
            return Err(no_reader());
        }
        let mut matches = readers
            .iter()
            .filter(|s| s.device_id.as_deref() == Some(id));
        let bad = || {
            Error::new(
                "DEVICE_SELECTION",
                "Choose a unique device ID from epaper_discover_devices",
            )
        };
        let s = matches.next().ok_or_else(bad)?;
        if matches.next().is_some() {
            return Err(bad());
        }
        check(cancel)?;
        self.host.save("selected", &json!({"id":id}))?;
        let mut data = json!({"hostname":HOST});
        optional(&mut data, "alias", self.alias(id)?);
        self.observe_reader(ctx, s, data["alias"].as_str());
        Ok(completed(Some(s), data))
    }

    async fn directory(
        &self,
        s: &Status,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Entry>> {
        let response = send(
            self.client
                .get(format!("{}/api/files", s.origin))
                .query(&[("path", path)]),
            cancel,
        )
        .await?;
        if !response.status().is_success() {
            let code = if matches!(response.status().as_u16(), 403 | 404) {
                "DIRECTORY_INACCESSIBLE"
            } else {
                "WIFI_DIRECTORY"
            };
            return Err(Error::new(code, "Cannot list the reader directory"));
        }
        read_json(response, 4 * 1024 * 1024, "WIFI_DIRECTORY", cancel).await
    }

    async fn entry(
        &self,
        s: &Status,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Entry>> {
        let (parent, name) = files::split(path);
        let lower = name.to_lowercase();
        Ok(self
            .directory(s, parent, cancel)
            .await?
            .into_iter()
            .find(|item| item.name.to_lowercase() == lower))
    }

    async fn folder(&self, s: &Status, path: &str, cancel: &CancellationToken) -> Result<()> {
        if path != "/"
            && !self
                .entry(s, path, cancel)
                .await?
                .is_some_and(|x| x.is_directory)
        {
            return Err(Error::new(
                "FOLDER_NOT_FOUND",
                "The SD destination folder does not exist",
            ));
        }
        Ok(())
    }

    async fn download(
        &self,
        s: &Status,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<Response> {
        let response = send(
            self.client
                .get(format!("{}/download", s.origin))
                .query(&[("path", path)])
                .timeout(TRANSFER),
            cancel,
        )
        .await?;
        if !response.status().is_success() {
            return Err(Error::new(
                match response.status() {
                    StatusCode::NOT_FOUND => "FILE_NOT_FOUND",
                    StatusCode::FORBIDDEN => "ACCESS_DENIED",
                    _ => "WIFI_DOWNLOAD",
                },
                "Could not download the reader file",
            ));
        }
        Ok(response)
    }

    async fn download_bytes(
        &self,
        s: &Status,
        path: &str,
        size: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        if size > files::MAX_BYTES {
            return Err(Error::new("FILE_SIZE", "The download exceeds 64 MiB"));
        }
        let response = self.download(s, path, cancel).await?;
        let bytes = read_body(response, size, "WIFI_DOWNLOAD_SIZE", cancel).await?;
        if bytes.len() != size {
            return Err(download_size());
        }
        Ok(bytes)
    }

    async fn hash_remote(
        &self,
        s: &Status,
        path: &str,
        size: usize,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let mut response = self.download(s, path, cancel).await?;
        let (mut received, mut digest) = (0, Sha256::new());
        while let Some(data) = cancellable(cancel, async {
            response.chunk().await.map_err(|_| unavailable())
        })
        .await?
        {
            if data.len() > size - received {
                return Err(download_size());
            }
            received += data.len();
            digest.update(data);
        }
        if received != size {
            return Err(download_size());
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    async fn verify(
        &self,
        s: &Status,
        path: &str,
        size: usize,
        digest: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if self
            .hash_remote(s, path, size, cancel)
            .await
            .is_ok_and(|remote| remote == digest)
        {
            return Ok(());
        }
        Err(Error::unknown(
            "UNVERIFIED_COMMIT",
            "Could not verify the SD file size and SHA-256",
        ))
    }

    async fn capabilities(&self, s: &Status, cancel: &CancellationToken) -> Result {
        let exports = model::config("EXPORT_ROOT")
            .is_some_and(|root| Path::new(&root).is_absolute() && Path::new(&root).is_dir());
        let (settings, firmware, fonts, (wifi_records, opds_records)) = tokio::join!(
            self.settings(s, true, cancel),
            self.file_transfer_firmware(s, cancel),
            self.font_list(s, cancel),
            self.credential_capabilities(s, cancel)
        );
        let firmware = firmware.ok().flatten();
        use reading::Firmware::{self, CrossInk, StockModern};
        let stock = firmware.is_some_and(Firmware::stock);
        let identified = s.device_id.is_some();
        check(cancel)?;
        let settings_available = settings.is_ok();
        let settings = settings.unwrap_or_default();
        let mut tools = vec![
            "epaper_get_capabilities",
            "epaper_get_status",
            "epaper_list_files",
            "epaper_get_file_info",
            "epaper_discover_devices",
            "epaper_reading_profile_list",
        ];
        if identified {
            tools.extend([
                "epaper_upload_ebook",
                "epaper_select_device",
                "epaper_set_device_alias",
                "epaper_organize_library",
                "epaper_apply_library_plan",
            ]);
        }
        if settings.iter().any(|x| x.valid(false)) {
            tools.extend(["epaper_get_settings", "epaper_reading_profile_save"]);
            if identified {
                tools.extend(["epaper_update_settings", "epaper_reading_profile_apply"]);
            }
        }
        if exports {
            tools.push("epaper_download_ebook");
            let sleep_modes = stock && settings.iter().any(settings::sleep_mode);
            if sleep_modes
                || firmware == Some(CrossInk)
                    && board::panel_size(&s.device) == Some((528, 792))
                    && settings.iter().any(settings::ink_sleep_mode)
            {
                tools.push("epaper_set_sleep_image");
            }
            tools.push("epaper_build_font");
            if sleep_modes {
                tools.push("epaper_set_sleep_overlay");
            }
            if identified
                && system_settings::boot_epoch(s).is_ok()
                && let Some(firmware) = firmware.filter(|firmware| firmware.stock())
                && self
                    .supports_system_settings_file(s, firmware, &settings, cancel)
                    .await
            {
                tools.push("epaper_update_system_settings_file");
            }
        }
        if fonts.is_ok() {
            tools.push("epaper_list_fonts");
        }
        if fonts.is_ok() && stock && identified {
            tools.push("epaper_install_font");
        }
        let mut firmware_versions = Vec::new();
        if let Some(firmware) = firmware {
            tools.extend([
                "epaper_list_recent_books",
                "epaper_get_reading_progress",
                "epaper_list_bookmarks",
                "epaper_export_clippings",
            ]);
            if identified {
                if !stock || settings_available {
                    tools.push("epaper_install_dictionary");
                }
                firmware_versions = firmware::supported_versions(s, firmware);
                if !firmware_versions.is_empty() {
                    tools.push("epaper_stage_firmware_update");
                }
            }
        }
        if matches!(firmware, Some(StockModern | CrossInk)) {
            tools.push("epaper_get_reading_stats");
        }
        if firmware == Some(StockModern) {
            tools.extend(["epaper_get_reading_history", "epaper_export_vocabulary"]);
        }
        if wifi_records {
            tools.push("epaper_list_wifi");
            if identified {
                tools.push("epaper_manage_wifi");
            }
        }
        if opds_records {
            tools.push("epaper_list_opds");
            if identified {
                tools.push("epaper_manage_opds");
            }
        }
        check(cancel)?;
        let mut data = json!({"service":"crosspoint-file-transfer","transport":"wifi","tools":tools,
            "upload_overwrite":false,"upload_resume":false,"write_identity_available":identified,
            "embedded_fonts":s.embedded_fonts,"firmware_versions":firmware_versions});
        if let Some((width, height)) = board::panel_size(&s.device) {
            data["panel_size"] = json!({"width":width,"height":height});
        }
        Ok(completed(Some(s), data))
    }

    async fn ensure_folders(
        &self,
        s: &Status,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut parent = "/".to_owned();
        for name in path.trim_start_matches('/').split('/') {
            let next = files::join(&parent, name);
            match self.entry(s, &next, cancel).await? {
                Some(entry) if !entry.is_directory => {
                    return Err(Error::new(
                        "TARGET_PATH",
                        "An upload folder is already a file",
                    ));
                }
                Some(_) => {}
                None => {
                    self.identity(s, cancel).await?;
                    let r = send(
                        self.client
                            .post(format!("{}/mkdir", s.origin))
                            .form(&[("path", parent.as_str()), ("name", name)]),
                        cancel,
                    )
                    .await?;
                    if !r.status().is_success() {
                        return Err(Error::new(
                            "WIFI_DIRECTORY",
                            "Cannot create the reader upload folder",
                        ));
                    }
                }
            }
            parent = next;
        }
        Ok(())
    }

    async fn upload_book(&self, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let subdir = args["target_subdir"].as_str();
        if let Some(dir) = subdir {
            files::relative(dir, None)?;
        }
        let source = load_source(text(args, "local_path"), "books", cancel).await?;
        let relative = subdir.map_or_else(
            || source.name.clone(),
            |dir| format!("{dir}/{}", source.name),
        );
        files::relative(&relative, Some("books"))?;
        let target = format!("/books/{relative}");
        let (parent, _) = files::split(&target);
        let s = self.connect(ctx).await?;
        if s.device_id.is_none() {
            return Err(missing_id());
        }
        let (source, optimization) = if files::extension(&source.name) == "epub" {
            if flag(args, "optimize_epub", true) {
                ctx.phase(Phase::Preparing);
                let (source, report) =
                    crate::epub::optimize(source, &s.device, s.embedded_fonts, cancel).await?;
                let mut data = json!(report);
                data["state"] = json!("optimized");
                (source, Some(data))
            } else {
                (source, Some(json!({"state":"disabled"})))
            }
        } else {
            (source, None)
        };
        let digest = files::digest(&source.bytes);
        let size = source.bytes.len();
        self.ensure_folders(&s, parent, cancel).await?;
        if self.entry(&s, &target, cancel).await?.is_some() {
            return Err(target_exists());
        }
        self.identity(&s, cancel).await?;
        check(cancel)?;
        let response = post_file(
            self.client
                .post(format!("{}/upload", s.origin))
                .query(&[("path", parent)]),
            &source.name,
            source.bytes,
            None,
            ctx,
            0,
            size,
        )
        .await;
        let verified = async {
            let response = response?;
            let status = response.status();
            let reply = read_body(response, 2048, "WIFI_RESPONSE_TOO_LARGE", cancel).await?;
            if status == StatusCode::BAD_REQUEST && reply.starts_with(b"File already exists:") {
                return Err(target_exists());
            }
            if !status.is_success() || !reply.starts_with(b"File uploaded successfully:") {
                return Err(Error::unknown(
                    "WIFI_UPLOAD_REJECTED",
                    "CrossPoint did not acknowledge the Wi-Fi upload",
                ));
            }
            ctx.phase(Phase::Verifying);
            self.verify(&s, &target, size, &digest, cancel).await?;
            let current = self
                .status(&s.origin, Duration::from_secs(15), cancel)
                .await?;
            if current.device_id != s.device_id {
                return Err(Error::unknown(
                    "DEVICE_CHANGED",
                    "The reader changed before upload verification completed",
                ));
            }
            self.observe_reader(ctx, &current, None);
            Ok(())
        }
        .await;
        let mut result = completed(
            Some(&s),
            json!({"device_path":target,"total_bytes":size,"checksum_verified":verified.is_ok()}),
        );
        result["rel_path"] = json!(relative);
        result["total_bytes"] = json!(size);
        result["sha256"] = json!(digest);
        optional(&mut result["data"], "epub_optimization", optimization);
        match verified {
            Ok(()) => {
                result["bytes_transferred"] = json!(size);
                Ok(result)
            }
            Err(e) if e.code == "TARGET_EXISTS" => Err(e),
            Err(e) if e.state == "unknown" => Ok(e.annotate(result)),
            Err(error) => {
                self.observe_error(ctx, &error.code);
                Ok(Error::unknown(
                    "WIFI_UPLOAD_UNCERTAIN",
                    "The Wi-Fi upload could not be verified. Inspect the destination before retrying",
                )
                .annotate(result))
            }
        }
    }

    pub async fn call(&mut self, name: &str, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        check(cancel)?;
        match name {
            "epaper_discover_devices" => return self.discover(ctx).await,
            "epaper_select_device" => return self.select(text(args, "device_id"), ctx).await,
            "epaper_reading_profile_list" => {
                return Ok(completed(None, json!({"profiles":self.host.profiles()?})));
            }
            "epaper_build_font" => return crate::font::export(args, cancel).await,
            "epaper_upload_ebook" => return self.upload_book(args, ctx).await,
            "epaper_apply_library_plan" => return self.apply_plan(args, ctx).await,
            "epaper_install_font" => return self.install_font(args, ctx).await,
            "epaper_reading_profile_apply" => return self.apply_profile(args, ctx).await,
            _ => {}
        }
        let s = self.connect(ctx).await?;
        match name {
            "epaper_get_capabilities" => self.capabilities(&s, cancel).await,
            "epaper_get_status" => {
                let mut data = json!({"model":s.device,"firmware":s.version,"file_transfer":true,"ipv4":s.ip.as_deref().unwrap_or_else(|| endpoint_ip(&s)),"wifi_mode":s.mode});
                optional(&mut data, "rssi_dbm", s.rssi.as_ref());
                optional(&mut data, "uptime_seconds", s.uptime.as_ref());
                optional(&mut data, "internal_free_bytes", s.free_heap.as_ref());
                if self.settings_pending(&s)? {
                    data["settings_reboot_pending"] = json!(true);
                }
                Ok(completed(Some(&s), data))
            }
            "epaper_set_device_alias" => {
                let id = s.device_id.as_ref().ok_or_else(missing_id)?;
                self.host.save(&format!("alias-{id}"), &args["alias"])?;
                self.observe_reader(ctx, &s, args["alias"].as_str());
                Ok(completed(Some(&s), json!({"alias":args["alias"]})))
            }
            "epaper_list_files" => self.list(&s, args, cancel).await,
            "epaper_get_file_info" => {
                let path = book_target(args)?;
                let data = self.entry(&s, &path, cancel).await?.map_or_else(
                    || json!({"exists":false}),
                    |item| json!({"exists":true,"size":item.size,"directory":item.is_directory}),
                );
                Ok(completed(Some(&s), data))
            }
            "epaper_download_ebook" => {
                let path = book_target(args)?;
                let item = self
                    .entry(&s, &path, cancel)
                    .await?
                    .filter(|x| !x.is_directory)
                    .ok_or_else(|| {
                        Error::new("FILE_NOT_FOUND", "The reader book does not exist")
                    })?;
                let bytes = self.download_bytes(&s, &path, item.size, cancel).await?;
                if self
                    .status(&s.origin, Duration::from_secs(15), cancel)
                    .await?
                    .device_id
                    != s.device_id
                {
                    return Err(Error::new(
                        "DEVICE_CHANGED",
                        "The reader identity changed during download",
                    ));
                }
                let mut exported = files::export(
                    args["output_name"].as_str().unwrap_or(&item.name),
                    &bytes,
                    cancel,
                )?;
                exported["device_path"] = json!(path);
                Ok(completed(Some(&s), exported))
            }
            "epaper_organize_library" => self.preview_plan(&s, args, cancel).await,
            "epaper_get_settings" => {
                let settings = self.settings(&s, false, cancel).await?;
                Ok(completed(
                    Some(&s),
                    json!({"settings":settings,"snapshot":settings::snapshot(&settings)}),
                ))
            }
            "epaper_update_settings" => {
                self.update_settings(
                    &s,
                    &args["values"],
                    &args["baseline"],
                    flag(args, "preview", false),
                    cancel,
                )
                .await
            }
            "epaper_reading_profile_save" => self.save_profile(&s, args, cancel).await,
            "epaper_list_fonts" => Ok(completed(
                Some(&s),
                json!(self.font_list(&s, cancel).await?),
            )),
            "epaper_list_recent_books"
            | "epaper_get_reading_progress"
            | "epaper_list_bookmarks"
            | "epaper_export_clippings" => self.reading(&s, name, args, cancel).await,
            "epaper_install_dictionary" => self.install_dictionary(&s, args, ctx).await,
            "epaper_list_wifi" => {
                self.list_credentials(&s, credentials::Kind::Wifi, cancel)
                    .await
            }
            "epaper_list_opds" => {
                self.list_credentials(&s, credentials::Kind::Opds, cancel)
                    .await
            }
            "epaper_manage_wifi" => {
                self.manage_credentials(&s, credentials::Kind::Wifi, args, ctx)
                    .await
            }
            "epaper_manage_opds" => {
                self.manage_credentials(&s, credentials::Kind::Opds, args, ctx)
                    .await
            }
            "epaper_set_sleep_image" => self.sleep_image(&s, args, ctx).await,
            "epaper_set_sleep_overlay" => self.sleep_overlay(&s, args, ctx).await,
            "epaper_stage_firmware_update" => self.stage_firmware(&s, args, ctx).await,
            "epaper_update_system_settings_file" => {
                self.update_system_settings(&s, args, ctx).await
            }
            "epaper_get_reading_history"
            | "epaper_get_reading_stats"
            | "epaper_export_vocabulary" => self.observations(&s, name, args, cancel).await,
            _ => Err(Error::new("UNKNOWN_TOOL", "Tool not found")),
        }
    }
}

fn endpoint_ip(s: &Status) -> &str {
    s.origin
        .trim_start_matches("http://")
        .split(':')
        .next()
        .unwrap_or_default()
}

fn target_exists() -> Error {
    Error::new("TARGET_EXISTS", "The destination already exists")
}
fn download_size() -> Error {
    Error::new(
        "WIFI_DOWNLOAD_SIZE",
        "The downloaded size differs from the reader listing",
    )
}

fn book_target(args: &Value) -> Result<String> {
    match (args["rel_path"].as_str(), args["device_path"].as_str()) {
        (None, Some(path)) => {
            files::sd_book(path)?;
            Ok(path.into())
        }
        (Some(path), None) => {
            files::relative(path, Some("books"))?;
            Ok(format!("/books/{path}"))
        }
        _ => Err(Error::new(
            "INVALID_DEVICE_PATH",
            "Supply device_path from the library or rel_path within /books",
        )),
    }
}

async fn load_source(
    path: &str,
    category: &'static str,
    cancel: &CancellationToken,
) -> Result<Source> {
    let (path, cancel) = (path.to_owned(), cancel.clone());
    tokio::task::spawn_blocking(move || files::source(&path, category, &cancel))
        .await
        .map_err(|_| Error::new("LOCAL_FILE", "Cannot open the approved source file"))?
}

async fn post_file(
    request: RequestBuilder,
    name: &str,
    data: Vec<u8>,
    family: Option<&str>,
    ctx: &Context,
    offset: usize,
    total: usize,
) -> Result<Response> {
    ctx.phase(Phase::Sending);
    let boundary = format!("crosspiont-{}", Uuid::new_v4().simple());
    let mut prefix = family.map_or_else(String::new, |family| {
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"family\"\r\n\r\n{family}\r\n"
        )
    });
    prefix.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"));
    let suffix = Bytes::from(format!("\r\n--{boundary}--\r\n"));
    let len = prefix.len() + data.len() + suffix.len();
    let bytes = Bytes::from(data);
    let mut chunks = Vec::with_capacity(bytes.len().div_ceil(65536) + 2);
    chunks.push((Bytes::from(prefix), None));
    for start in (0..bytes.len()).step_by(65536) {
        let end = (start + 65536).min(bytes.len());
        chunks.push((bytes.slice(start..end), Some(offset + end)));
    }
    chunks.push((suffix, None));
    let report = Arc::new(ctx.progress_callback());
    let stream = futures_util::stream::iter(chunks.into_iter().map(move |(chunk, sent)| {
        if let Some(sent) = sent {
            report(sent, total);
        }
        Ok::<_, std::io::Error>(chunk)
    }));
    send(
        request
            .timeout(TRANSFER)
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("content-length", len)
            .body(reqwest::Body::wrap_stream(stream)),
        &ctx.cancel,
    )
    .await
}
