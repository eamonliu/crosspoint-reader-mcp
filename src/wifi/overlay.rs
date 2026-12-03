use super::*;
use crate::sleep;

const OVERLAY_PATH: &str = "/sleep-overlay.bmp";

impl Wifi {
    pub(super) async fn sleep_overlay(&self, s: &Status, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        if !self.baseline(s, cancel).await?
            || !self
                .settings(s, true, cancel)
                .await?
                .iter()
                .any(settings::sleep_mode)
        {
            return Err(Error::new(
                "OVERLAY_UNSUPPORTED",
                "Transparent sleep overlays are available on X3 with supported stock CrossPoint firmware",
            ));
        }
        let preview = flag(args, "preview", true);
        let original = self.entry(s, OVERLAY_PATH, cancel).await?;
        if !preview {
            if self.settings_pending(s)? {
                return Err(Error::new(
                    "SETTINGS_REBOOT_PENDING",
                    "Reconnect after rebooting before changing the sleep mode",
                ));
            }
            self.identity(s, cancel).await?;
            if original.as_ref().is_some_and(|e| e.is_directory)
                || original.is_some() && !flag(args, "replace", false)
            {
                return Err(Error::new(
                    "TARGET_EXISTS",
                    "The overlay path is occupied. Use replace to back up and replace an existing file",
                ));
            }
        }
        let source = load_source(text(args, "local_path"), "images", cancel).await?;
        let (cover, landscape) = (args["fit"] == "cover", args["orientation"] == "landscape");
        let image = cancellable(cancel, async {
            tokio::task::spawn_blocking(move || sleep::overlay(&source.bytes, cover, landscape))
                .await
                .map_err(|_| Error::new("IMAGE_CONTENT", "Could not process the overlay"))?
        })
        .await?;
        let id = Uuid::new_v4();
        let mode = args["mode"].as_str().unwrap_or("transparent");
        let wire = if mode == "cover_transparent" { 8 } else { 7 };
        let preview_receipt =
            files::export(&format!("overlay-preview-{id}.png"), &image.preview, cancel)?;
        let size = image.bmp.len();
        let digest = files::digest(&image.bmp);
        let mut data = json!({"preview":preview_receipt,"preview_only":preview,"width":image.width,"height":image.height,
            "device_path":OVERLAY_PATH,"mode":mode,"original_present":original.is_some(),
            "device_image":{"width":sleep::WIDTH,"height":sleep::HEIGHT,"bits_per_pixel":32,"bytes":size,"sha256":digest},
            "file_verified":false,"mode_verified":false,"pending_device_confirmation":false});
        if preview {
            return Ok(completed(Some(s), data));
        }
        if let Some(original) = original.as_ref() {
            let bytes = self
                .download_bytes(s, OVERLAY_PATH, original.size, cancel)
                .await?;
            self.identity(s, cancel).await?;
            let exported = files::export(&format!("overlay-backup-{id}.bmp"), &bytes, cancel)?;
            data["backup"] = exported;
            if self
                .hash_remote(s, OVERLAY_PATH, original.size, cancel)
                .await?
                != files::digest(&bytes)
            {
                return Ok(Error::new(
                    "OVERLAY_CONFLICT",
                    "The fixed overlay changed while preparing its backup",
                )
                .annotate(completed(Some(s), data)));
            }
        }
        self.identity(s, cancel).await?;
        check(cancel)?;
        let mut request = self
            .client
            .post(format!("{}/upload", s.origin))
            .query(&[("path", "/")]);
        if original.is_some() {
            request = request.query(&[("overwrite", "1")]);
        }
        let reply = post_file(request, "sleep-overlay.bmp", image.bmp, None, ctx, 0, size).await;
        if let Ok(reply) = reply
            && reply.status() == StatusCode::BAD_REQUEST
            && read_body(reply, 2048, "WIFI_RESPONSE_TOO_LARGE", cancel)
                .await
                .is_ok_and(|b| b.starts_with(b"File already exists:"))
        {
            return Ok(target_exists().annotate(completed(Some(s), data)));
        }
        ctx.phase(super::Phase::Verifying);
        if self
            .verify(s, OVERLAY_PATH, size, &digest, cancel)
            .await
            .is_err()
            || self.identity(s, cancel).await.is_err()
        {
            return Ok(Error::unknown(
                "OVERLAY_UPLOAD_UNVERIFIED",
                "Check the overlay file on the reader before retrying",
            )
            .annotate(completed(Some(s), data)));
        }
        data["file_verified"] = json!(true);
        let settings = self
            .post_settings(s, &json!({"sleepScreen":wire}), cancel)
            .await;
        if !settings.is_ok_and(|settings| {
            settings
                .iter()
                .any(|item| settings::sleep_mode(item) && item.value == wire)
        }) {
            return Ok(Error::unknown(
                "OVERLAY_MODE_UNVERIFIED",
                "The overlay file is verified. Check the reader's saved mode before retrying",
            )
            .annotate(completed(Some(s), data)));
        }
        data["mode_verified"] = json!(true);
        data["pending_device_confirmation"] = json!(true);
        Ok(completed(Some(s), data))
    }
}
