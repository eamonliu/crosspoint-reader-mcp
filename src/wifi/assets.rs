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

impl Wifi {
    pub(super) async fn baseline(&self, s: &Status, cancel: &CancellationToken) -> Result<bool> {
        if s.version != "2.0.0" || s.device != "X3" {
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
        let s = self.connect(cancel).await?;
        if s.device_id.is_none() {
            return Err(missing_id());
        }
        if !self.baseline(&s, cancel).await? {
            return Err(Error::new(
                "FONT_INSTALL_UNSUPPORTED",
                "Wi-Fi font installation is enabled for CrossPoint 2.0.0 on X3",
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
        let source = load_source(text(args, "local_path"), "images", cancel).await?;
        let unsupported = || {
            Error::new(
                "SLEEP_UNSUPPORTED",
                "Fixed sleep images are available for CrossPoint 2.0.0 on X3 with the verified sleep mode",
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
        let cover = args["fit"] == "cover";
        let landscape = args["orientation"] == "landscape";
        let image = cancellable(cancel, async {
            tokio::task::spawn_blocking(move || sleep::build(&source.bytes, cover, landscape))
                .await
                .map_err(|_| Error::new("IMAGE_CONTENT", "Could not process the source image"))?
        })
        .await?;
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
            self.verify(s, "/sleep.bmp", size, &digest, cancel).await?;
            self.identity(s, cancel).await?;
            data["file_verified"] = json!(true);
            let settings = self
                .post_settings(s, &json!({"sleepScreen":2}), cancel)
                .await?;
            if !settings
                .iter()
                .any(|setting| setting.key == "sleepScreen" && setting.value == 2)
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
