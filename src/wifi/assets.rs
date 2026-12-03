use super::*;
use crate::{font, sleep};

const FONT_ROOTS: [&str; 2] = ["/.fonts", "/fonts"];

#[derive(Deserialize, Serialize)]
pub(super) struct FontRegistry {
    #[serde(rename = "maxFamilies")]
    max_families: usize,
    #[serde(rename = "vectorFonts", skip_serializing_if = "Option::is_none")]
    vector_fonts: Option<bool>,
    families: Vec<FontFamily>,
}
#[derive(Deserialize, Serialize)]
struct FontFamily {
    name: String,
    sizes: Vec<i64>,
    files: Vec<FontAsset>,
}
#[derive(Deserialize, Serialize)]
struct FontAsset {
    name: String,
    size: usize,
}

impl FontRegistry {
    pub(super) fn supports_ui_font(&self, family: &str) -> bool {
        self.families.iter().any(|entry| {
            entry.name == family
                && ([8, 10, 12].iter().all(|size| entry.sizes.contains(size))
                    || self.vector_fonts == Some(true) && entry.sizes.contains(&0))
        })
    }
}

impl Wifi {
    pub(super) async fn baseline(&self, s: &Status, cancel: &CancellationToken) -> Result<bool> {
        if (s.version != "2.0.0" && !reading::rc_version(&s.version)) || s.device != "X3" {
            return Ok(false);
        }
        let response = send(
            self.client.get(format!("{}/api/status-bars", s.origin)),
            cancel,
        )
        .await?;
        Ok(response.status() == StatusCode::NOT_FOUND)
    }

    pub(super) async fn font_list(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> Result<FontRegistry> {
        let response = send(self.client.get(format!("{}/api/fonts", s.origin)), cancel).await?;
        if !response.status().is_success() {
            return Err(Error::new(
                "FONTS_UNAVAILABLE",
                "The device did not provide a font registry",
            ));
        }
        read_json(response, 1024 * 1024, "FONTS_UNAVAILABLE", cancel).await
    }

    async fn font_files(
        &self,
        s: &Status,
        family: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, Entry)>> {
        let dirs = FONT_ROOTS.map(|root| files::join(root, family));
        let (first, second) = tokio::try_join!(
            self.directory(s, &dirs[0], cancel),
            self.directory(s, &dirs[1], cancel)
        )?;
        Ok(dirs
            .into_iter()
            .zip([first, second])
            .flat_map(|(dir, items)| {
                items
                    .into_iter()
                    .map(move |item| (files::join(&dir, &item.name), item))
            })
            .collect())
    }

    pub(super) async fn install_font(&self, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let family = text(args, "font_family_name");
        let fonts = font::prepare(args, cancel).await?;
        let s = self.connect(ctx).await?;
        if s.device_id.is_none() {
            return Err(missing_id());
        }
        if !self.baseline(&s, cancel).await? {
            return Err(Error::new(
                "FONT_INSTALL_UNSUPPORTED",
                "Wi-Fi font installation is enabled for supported CrossPoint firmware on X3",
            ));
        }
        let registry = self.font_list(&s, cancel).await?;
        let existing_family = registry
            .families
            .iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(family));
        if existing_family.is_some_and(|entry| entry.name != family) {
            return Err(Error::new(
                "FONT_FAMILY_CONFLICT",
                "Use the existing font family capitalization",
            ));
        }
        if existing_family.is_none() && registry.families.len() >= registry.max_families {
            return Err(Error::new(
                "FONT_FAMILY_LIMIT",
                "The reader has no capacity for another font family",
            ));
        }
        let existing = self.font_files(&s, family, cancel).await?;
        if fonts.iter().any(|font| {
            existing
                .iter()
                .any(|(_, entry)| entry.name.eq_ignore_ascii_case(&font.name))
                || existing_family.is_some_and(|f| {
                    f.files
                        .iter()
                        .any(|entry| entry.name.eq_ignore_ascii_case(&font.name))
                })
        }) {
            return Err(target_exists());
        }
        let mut installed = Vec::new();
        let total = fonts.iter().map(|file| file.data.len()).sum();
        let mut sent = 0;
        for file in fonts {
            let preflight = async {
                if self
                    .font_files(&s, family, cancel)
                    .await?
                    .iter()
                    .any(|(_, e)| e.name.eq_ignore_ascii_case(&file.name))
                {
                    return Err(target_exists());
                }
                self.identity(&s, cancel).await?;
                check(cancel)
            }
            .await;
            if let Err(error) = preflight {
                if installed.is_empty() {
                    return Err(error);
                }
                return Ok(error.annotate(completed(
                    Some(&s),
                    json!({"family":family,"files":installed}),
                )));
            }
            let digest = files::digest(&file.data);
            let size = file.data.len();
            let verified = async {
                let req = self.client.post(format!("{}/api/fonts/upload", s.origin));
                let response =
                    post_file(req, &file.name, file.data, Some(family), ctx, sent, total).await?;
                let ok = response.status().is_success();
                let ack: Value =
                    read_json(response, 4096, "FONT_UPLOAD_UNVERIFIED", cancel).await?;
                if !ok || ack["ok"] != true {
                    return Err(unavailable());
                }
                let (path, _) = self
                    .font_files(&s, family, cancel)
                    .await?
                    .into_iter()
                    .find(|(_, e)| !e.is_directory && e.name == file.name && e.size == size)
                    .ok_or_else(unavailable)?;
                ctx.phase(super::Phase::Verifying);
                self.verify(&s, &path, size, &digest, cancel).await?;
                let registry = self.font_list(&s, cancel).await?;
                if !registry.families.iter().any(|entry| {
                    entry.name == family
                        && entry.sizes.contains(&i64::from(file.points))
                        && entry
                            .files
                            .iter()
                            .any(|asset| asset.name == file.name && asset.size == size)
                }) {
                    return Err(unavailable());
                }
                self.identity(&s, cancel).await?;
                Ok(json!({"path":path,"size_pt":file.points,"bytes":size,"sha256":digest}))
            }
            .await;
            match verified {
                Ok(receipt) => { installed.push(receipt); sent += size; }
                Err(_) => return Ok(Error::unknown("FONT_UPLOAD_UNVERIFIED",
                    "The current font upload could not be verified. Check the reader font list before retrying")
                    .annotate(completed(Some(&s),json!({"family":family,"files":installed,"unverified_file":file.name})))),
            }
        }
        let mut data = json!({"family":family,"files":installed});
        if flag(args, "activate_now", false) {
            let activate = async {
                let failed = || {
                    Error::new(
                        "FONT_ACTIVATION",
                        "The installed family could not be verified as active",
                    )
                };
                let requested = json!(family);
                let value = self
                    .settings(&s, false, cancel)
                    .await?
                    .iter()
                    .find(|setting| setting.key == "fontFamily")
                    .and_then(|setting| setting.wire(&requested))
                    .ok_or_else(failed)?;
                let updated = self
                    .post_settings(&s, &json!({"fontFamily":value}), cancel)
                    .await?;
                if !updated.iter().any(|setting| {
                    setting.key == "fontFamily" && setting.observed().as_ref() == Some(&requested)
                }) {
                    return Err(failed());
                }
                Ok(())
            }
            .await;
            if let Err(error) = activate {
                data["activation"] = json!("unverified");
                let mut failure = Error::new(
                    "FONT_ACTIVATION",
                    "Font upload verified. Activate the installed family on the reader or check its current settings",
                );
                failure.state = error.state;
                return Ok(failure.annotate(completed(Some(&s), data)));
            }
            data["activation"] = json!("verified");
        }
        Ok(completed(Some(&s), data))
    }

    pub(super) async fn sleep_image(&self, s: &Status, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        if args.get("local_path").is_some() == args.get("gallery_paths").is_some() {
            return Err(Error::new(
                "INVALID_SLEEP_SOURCE",
                "Supply a single local_path or a list of gallery_paths",
            ));
        }
        if args.get("gallery_paths").is_some() {
            if flag(args, "replace", false) {
                return Err(Error::new(
                    "INVALID_SLEEP_SOURCE",
                    "Use deactivate_fixed to allow a gallery to take precedence over a fixed image",
                ));
            }
            return self.sleep_gallery(s, args, ctx).await;
        }
        if flag(args, "deactivate_fixed", false) {
            return Err(Error::new(
                "INVALID_SLEEP_SOURCE",
                "Use deactivate_fixed when installing a gallery",
            ));
        }
        let unsupported = || {
            Error::new(
                "SLEEP_UNSUPPORTED",
                "Fixed sleep images are available for supported CrossPoint firmware on X3 with the verified sleep mode",
            )
        };
        if !self.baseline(s, cancel).await?
            || !self
                .settings(s, true, cancel)
                .await?
                .iter()
                .any(settings::sleep_mode)
        {
            return Err(unsupported());
        }
        let preview = flag(args, "preview", true);
        let original = self.entry(s, "/sleep.bmp", cancel).await?;
        if !preview && let Some(original) = &original {
            if original.is_directory {
                return Err(Error::new(
                    "TARGET_EXISTS",
                    "A directory occupies the fixed sleep image path",
                ));
            }
            if !flag(args, "replace", false) {
                return Err(Error::new(
                    "TARGET_EXISTS",
                    "The fixed sleep image already exists. Use replace to back it up and replace it",
                ));
            }
        }
        if !preview {
            self.identity(s, cancel).await?;
        }
        let image = build_image(text(args, "local_path"), args, cancel).await?;
        let mode = sleep_mode_value(args);
        let preview_receipt = files::export(&image_name("preview"), &image.preview, cancel)?;
        let digest = files::digest(&image.bmp);
        let size = image.bmp.len();
        let mut data = json!({"preview":preview_receipt,"width":image.width,"height":image.height,
            "replacing":original.is_some(),"device_path":"/sleep.bmp","file_verified":false,"mode_verified":false,
            "pending_device_confirmation":false,
            "device_image":{"width":sleep::WIDTH,"height":sleep::HEIGHT,"bits_per_pixel":2,"bytes":size,"sha256":digest}});
        if preview {
            return Ok(completed(Some(s), data));
        }
        let preflight = async {
            if let Some(original) = &original {
                let bytes = self
                    .download_bytes(s, "/sleep.bmp", original.size, cancel)
                    .await?;
                self.identity(s, cancel).await?;
                let exported = files::export(&image_name("backup"), &bytes, cancel)?;
                data["backup"] = exported;
                self.verify(
                    s,
                    "/sleep.bmp",
                    original.size,
                    text(&data["backup"], "sha256"),
                    cancel,
                )
                .await?;
            }
            self.identity(s, cancel).await?;
            check(cancel)
        }
        .await;
        if let Err(error) = preflight {
            let mut error = error;
            if error.state == "unknown" {
                error.state = "failed";
            }
            return Ok(error.annotate(completed(Some(s), data)));
        }
        let outcome: Result<()> = async {
            let mut req = self
                .client
                .post(format!("{}/upload", s.origin))
                .query(&[("path", "/")]);
            if original.is_some() {
                req = req.query(&[("overwrite", "1")]);
            }
            let response = post_file(req, "sleep.bmp", image.bmp, None, ctx, 0, size).await?;
            let ok = response.status().is_success();
            let ack = read_body(response, 2048, "WIFI_RESPONSE_TOO_LARGE", cancel).await?;
            if !ok || !ack.starts_with(b"File uploaded successfully:") {
                return Err(unavailable());
            }
            ctx.phase(super::Phase::Verifying);
            self.verify(s, "/sleep.bmp", size, &digest, cancel).await?;
            self.identity(s, cancel).await?;
            data["file_verified"] = json!(true);
            let settings = self
                .post_settings(s, &json!({"sleepScreen":mode}), cancel)
                .await?;
            if !settings
                .iter()
                .any(|setting| setting.key == "sleepScreen" && setting.value == mode)
            {
                return Err(unavailable());
            }
            data["mode_verified"] = json!(true);
            data["pending_device_confirmation"] = json!(true);
            Ok(())
        }
        .await;
        let result = completed(Some(s), data);
        Ok(if outcome.is_ok() {
            result
        } else {
            Error::unknown("SLEEP_UNVERIFIED",
            "Inspect the fixed image and mode before retrying. The local backup, when created, is in the result.").annotate(result)
        })
    }
}

fn image_name(kind: &str) -> String {
    let random = Uuid::new_v4().simple().to_string();
    format!("sleep-{kind}-{}.bmp", &random[..12])
}

pub(super) struct Asset {
    pub path: String,
    bytes: Vec<u8>,
    digest: String,
}

impl Asset {
    pub(super) fn bytes(&self) -> usize {
        self.bytes.len()
    }
    pub(super) fn sha256(&self) -> &str {
        &self.digest
    }
    pub(super) fn new(path: String, bytes: Vec<u8>) -> Self {
        let digest = files::digest(&bytes);
        Self {
            path,
            bytes,
            digest,
        }
    }
}

async fn build_image(
    path: &str,
    args: &Value,
    cancel: &CancellationToken,
) -> Result<sleep::SleepImage> {
    let source = load_source(path, "images", cancel).await?;
    let cover = args["fit"] == "cover";
    let landscape = args["orientation"] == "landscape";
    cancellable(cancel, async {
        tokio::task::spawn_blocking(move || sleep::build(&source.bytes, cover, landscape))
            .await
            .map_err(|_| Error::new("IMAGE_CONTENT", "Could not process the source image"))?
    })
    .await
}

fn sleep_mode_value(args: &Value) -> i64 {
    if args["mode"] == "cover_custom" { 4 } else { 2 }
}

impl Wifi {
    pub(super) async fn install_assets(
        &self,
        s: &Status,
        assets: Vec<Asset>,
        ctx: &Context,
        results: &mut Value,
    ) -> Result<()> {
        let cancel = &ctx.cancel;
        let total = assets.iter().map(|a| a.bytes.len()).sum::<usize>();
        let mut done = 0;
        for asset in assets {
            let (parent, name) = files::split(&asset.path);
            let size = asset.bytes.len();
            let existing = self.entry(s, &asset.path, cancel).await?;
            if let Some(existing) = existing.as_ref() {
                if existing.is_directory
                    || existing.size != size
                    || self.hash_remote(s, &asset.path, size, cancel).await? != asset.digest
                {
                    return Err(target_exists());
                }
            } else {
                self.identity(s, cancel).await?;
                check(cancel)?;
                let request = self
                    .client
                    .post(format!("{}/upload", s.origin))
                    .query(&[("path", parent)]);
                let response = post_file(request, name, asset.bytes, None, ctx, done, total).await;
                if let Ok(response) = response {
                    let status = response.status();
                    let ack = read_body(response, 2048, "WIFI_RESPONSE_TOO_LARGE", cancel).await;
                    if status == StatusCode::BAD_REQUEST
                        && ack.is_ok_and(|ack| ack.starts_with(b"File already exists:"))
                    {
                        return Err(target_exists());
                    }
                }
                ctx.phase(super::Phase::Verifying);
                // Even if the write reply is lost, an exact readback can prove the asset is present.
                if self.identity(s, cancel).await.is_err()
                    || self
                        .verify(s, &asset.path, size, &asset.digest, cancel)
                        .await
                        .is_err()
                {
                    return Err(Error::unknown(
                        "ASSET_UPLOAD_UNVERIFIED",
                        &format!(
                            "Inspect {} on the reader before retrying the upload",
                            asset.path
                        ),
                    ));
                }
            }
            self.identity(s, cancel).await.map_err(|_| {
                Error::unknown(
                    "ASSET_UPLOAD_UNVERIFIED",
                    "The reader identity could not be verified after checking the asset",
                )
            })?;
            results.as_array_mut().expect("asset receipt list").push(json!({
                "device_path":asset.path,"bytes":size,"sha256":asset.digest,"verified":true,"reused":existing.is_some()
            }));
            done += size;
        }
        Ok(())
    }

    async fn ink_gallery_directory(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let state = self
            .read_record(s, "/.crosspoint/state.json", 512 * 1024, cancel)
            .await?;
        let preferred = if let Some(bytes) = state {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct State {
                preferred_sleep_folder_path: Option<String>,
            }
            serde_json::from_slice::<State>(&bytes)
                .map_err(|_| {
                    Error::new(
                        "SLEEP_GALLERY_UNSUPPORTED",
                        "The reader's preferred gallery could not be read",
                    )
                })?
                .preferred_sleep_folder_path
        } else {
            None
        };
        if let Some(path) = preferred.as_deref().filter(|p| !p.is_empty()) {
            if path != "/.sleep" {
                files::sd_path(path)?;
            }
            if path == "/" {
                return Err(Error::new(
                    "SLEEP_GALLERY_UNSUPPORTED",
                    "Choose a dedicated sleep gallery folder on the reader",
                ));
            }
            if self
                .entry(s, path, cancel)
                .await?
                .is_some_and(|e| e.is_directory)
            {
                return Ok(path.to_owned());
            }
        }
        for path in ["/.sleep", "/sleep"] {
            if let Some(entry) = self
                .entry(s, path, cancel)
                .await?
                .filter(|e| e.is_directory)
            {
                return Ok(files::join("/", &entry.name));
            }
        }
        Ok("/sleep".into())
    }

    pub(super) async fn sleep_gallery(&self, s: &Status, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let firmware = self.reading_firmware(s, cancel).await?;
        let is_ink = firmware == Some(reading::Firmware::CrossInk);
        let mode_setting = if is_ink {
            settings::ink_sleep_mode
        } else {
            settings::sleep_mode
        };
        if firmware.is_none()
            || s.device != "X3"
            || !self
                .settings(s, true, cancel)
                .await?
                .iter()
                .any(mode_setting)
        {
            return Err(Error::new(
                "SLEEP_UNSUPPORTED",
                "Sleep galleries are enabled on X3 with supported CrossPoint or CrossInk 2.0.0 firmware",
            ));
        }
        let preview = flag(args, "preview", true);
        let root = if is_ink {
            self.ink_gallery_directory(s, cancel).await?
        } else {
            "/sleep".into()
        };
        let fixed_path = "/sleep.bmp";
        let fixed = if is_ink {
            None
        } else {
            self.entry(s, fixed_path, cancel).await?
        };
        let would_disable = fixed.as_ref().is_some_and(|entry| !entry.is_directory);
        let disable = flag(args, "deactivate_fixed", false);
        if disable && is_ink {
            return Err(Error::new(
                "INVALID_SLEEP_SOURCE",
                "CrossInk galleries take priority over the fixed fallback image",
            ));
        }
        if !preview && s.device_id.is_none() {
            return Err(missing_id());
        }
        let mut assets = Vec::new();
        let mut previews = Vec::new();
        let mut seen = HashSet::new();
        for path in args["gallery_paths"]
            .as_array()
            .expect("validated gallery paths")
        {
            let image =
                build_image(path.as_str().expect("validated source path"), args, cancel).await?;
            let digest = files::digest(&image.bmp);
            if !seen.insert(digest.clone()) {
                continue;
            }
            let name = format!("mcp-{}.bmp", &digest[..24]);
            let target = files::join(&root, &name);
            let rendered = files::export(&image_name("preview"), &image.preview, cancel)?;
            previews.push(json!({"device_path":target,"preview":rendered,"sha256":digest,"bytes":image.bmp.len(),
                "width":image.width,"height":image.height}));
            assets.push(Asset {
                path: target,
                digest,
                bytes: image.bmp,
            });
        }
        let cover_custom = args["mode"] == "cover_custom";
        let mode = if is_ink {
            // CrossInk's HTTP API uses display indices, which differ from its internal enum.
            if cover_custom { 5 } else { 3 }
        } else {
            sleep_mode_value(args)
        };
        let mut data = json!({"previews":previews,"files":[],"gallery_path":root,
            "mode":if cover_custom {"cover_custom"} else {"custom"},
            "fixed_image_blocks_gallery":would_disable,"preview_only":preview,
            "mode_verified":false,"pending_device_confirmation":false,
            "also_reads_hidden_gallery":!is_ink});
        if preview {
            return Ok(completed(Some(s), data));
        }
        if fixed.as_ref().is_some_and(|f| f.is_directory) {
            return Ok(Error::new(
                "TARGET_EXISTS",
                "A directory occupies the fixed sleep image path",
            )
            .annotate(completed(Some(s), data)));
        }
        if would_disable && !disable {
            return Ok(Error::new("SLEEP_FIXED_HAS_PRIORITY",
                "The fixed image takes priority. Confirm deactivate_fixed to back it up and rename it")
                .annotate(completed(Some(s),data)));
        }
        let mut backup = None;
        if let Some(fixed) = fixed {
            let snapshot = self
                .download_bytes(s, fixed_path, fixed.size, cancel)
                .await?;
            self.identity(s, cancel).await?;
            let filename = image_name("backup");
            data["backup"] = files::export(&filename, &snapshot, cancel)?;
            let backup_path = files::join("/", &filename);
            if self.entry(s, &backup_path, cancel).await?.is_some() {
                return Err(target_exists());
            }
            backup = Some((filename, backup_path, fixed.size, files::digest(&snapshot)));
        }
        let outcome: Result<()> = async {
            self.ensure_folders(s, &root, cancel).await?;
            self.install_assets(s, assets, ctx, &mut data["files"])
                .await?;
            if is_ink && self.ink_gallery_directory(s, cancel).await? != root {
                return Err(Error::new(
                    "SLEEP_GALLERY_CHANGED",
                    "The reader switched its preferred gallery while uploading",
                ));
            }
            if let Some((filename, dest, size, digest)) = backup {
                self.identity(s, cancel).await?;
                if self.hash_remote(s, fixed_path, size, cancel).await? != digest {
                    return Err(Error::new(
                        "SLEEP_FIXED_CHANGED",
                        "The original sleep image changed while preparing the gallery",
                    ));
                }
                if self.entry(s, &dest, cancel).await?.is_some() {
                    return Err(target_exists());
                }
                self.identity(s, cancel).await?;
                check(cancel)?;
                data["fixed_image_backup_device_path"] = json!(dest);
                let request = self
                    .client
                    .post(format!("{}/rename", s.origin))
                    .form(&[("path", fixed_path), ("name", filename.as_str())]);
                let _ = send(request, cancel).await;
                let renamed = async {
                    if self.entry(s, fixed_path, cancel).await?.is_some() {
                        return Err(unavailable());
                    }
                    ctx.phase(super::Phase::Verifying);
                    self.verify(s, &dest, size, &digest, cancel).await?;
                    self.identity(s, cancel).await
                }
                .await;
                if renamed.is_err() {
                    return Err(Error::unknown(
                        "SLEEP_FIXED_RENAME_UNVERIFIED",
                        "Check the fixed image and the reported backup path before retrying",
                    ));
                }
                data["fixed_image_deactivated"] = json!(true);
            } else if !is_ink && self.entry(s, fixed_path, cancel).await?.is_some() {
                return Err(Error::new(
                    "SLEEP_FIXED_CHANGED",
                    "A fixed image appeared while preparing the gallery",
                ));
            }
            let settings = self
                .post_settings(s, &json!({"sleepScreen":mode}), cancel)
                .await?;
            if !settings
                .iter()
                .any(|item| mode_setting(item) && item.value == mode)
            {
                return Err(Error::unknown(
                    "SLEEP_MODE_UNVERIFIED",
                    "The reader's saved sleep mode could not be confirmed",
                ));
            }
            data["mode_verified"] = json!(true);
            data["pending_device_confirmation"] = json!(true);
            Ok(())
        }
        .await;
        let result = completed(Some(s), data);
        Ok(match outcome {
            Ok(()) => result,
            Err(error) => error.annotate(result),
        })
    }
}
