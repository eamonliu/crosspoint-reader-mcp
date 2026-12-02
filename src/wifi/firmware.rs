use super::{assets::Asset, reading::Firmware, *};

struct Release {
    version: &'static str,
    file: &'static str,
    bytes: usize,
    sha256: &'static str,
}

// GitHub release asset digests for the shared X3/X4 SD update images.
const RELEASES: [Release; 3] = [
    Release {
        version: "2.0.0",
        file: "crosspoint-2.0.0-x3-x4.bin",
        bytes: 5537104,
        sha256: "56d27fec71c6b6ec62a1bcf508cefa80805b4a63ff6eb8793ae754bfb5f8a877",
    },
    Release {
        version: "2.1.0rc",
        file: "crosspoint-2.1.0rc-x3-x4.bin",
        bytes: 5691680,
        sha256: "0aa8b11a8590f41b704a8c2bc9eee3fe081ebcb7482b3904aa54e777b110cf30",
    },
    Release {
        version: "crossink-v2.0.0",
        file: "firmware-x3-x4-v2.0.0.bin",
        bytes: 6302752,
        sha256: "8cf11569f026b5a0d0136070b06b23c56ef3559285ad2db7b3d6467266718948",
    },
];

impl Wifi {
    pub(super) async fn stage_firmware(&self, s: &Status, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let release = RELEASES
            .iter()
            .find(|item| item.version == text(args, "target_version"))
            .ok_or_else(|| {
                Error::new(
                    "FIRMWARE_UNSUPPORTED",
                    "Choose a supported X3/X4 release image",
                )
            })?;
        let compatible = match self.reading_firmware(s, cancel).await? {
            Some(Firmware::Stock | Firmware::StockRc) => release.version != "crossink-v2.0.0",
            Some(Firmware::CrossInk) => release.version == "crossink-v2.0.0",
            None => false,
        };
        if !compatible {
            return Err(Error::new(
                "FIRMWARE_UNSUPPORTED",
                "The known release image must match the reader model and firmware family",
            ));
        }
        let source = load_source(text(args, "local_path"), "firmware", cancel).await?;
        let path = format!("/firmware/{}", release.file);
        let asset = Asset::new(path.clone(), source.bytes);
        if asset.bytes() != release.bytes || asset.sha256() != release.sha256 {
            return Err(Error::new(
                "FIRMWARE_CHECKSUM_MISMATCH",
                "The file does not match the published X3/X4 release asset SHA-256 and size",
            ));
        }
        let preview = flag(args, "preview", true);
        let mut data = json!({"device_path":path,"model":s.device,"current_version":s.version,
            "target_version":release.version,"bytes":release.bytes,"sha256":release.sha256,
            "preview_only":preview,"staged":false,"pending_device_confirmation":false});
        if preview {
            return Ok(completed(Some(s), data));
        }
        if !flag(args, "confirmed", false) {
            return Err(Error::new(
                "CONFIRMATION_REQUIRED",
                "Confirm the reader model, target release, and SD path before staging",
            ));
        }
        self.identity(s, cancel).await?;
        self.ensure_folders(s, "/firmware", cancel).await?;
        let mut receipts = json!([]);
        if let Err(error) = self
            .install_assets(s, vec![asset], ctx, &mut receipts)
            .await
        {
            return Ok(error.annotate(completed(Some(s), data)));
        }
        data["receipt"] = receipts[0].clone();
        data["staged"] = json!(true);
        data["pending_device_confirmation"] = json!(true);
        Ok(completed(Some(s), data))
    }
}
