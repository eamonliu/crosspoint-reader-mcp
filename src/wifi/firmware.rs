use super::{assets::Asset, reading::Firmware, *};

struct Release {
    version: &'static str,
    target: &'static str,
    file: &'static str,
    bytes: usize,
    sha256: &'static str,
}

macro_rules! stock {
    ($version:literal, $target:literal, $bytes:literal, $sha256:literal) => {
        Release {
            version: $version,
            target: $target,
            file: concat!("crosspoint-", $version, "-", $target, ".bin"),
            bytes: $bytes,
            sha256: $sha256,
        }
    };
}

// Pinned GitHub release asset digests. A release tag can replace its assets,
// so keep the exact build version and digest for each supported hardware target.
const RELEASES: &[Release] = &[
    stock!(
        "2.0.0",
        "x3-x4",
        5_537_104,
        "56d27fec71c6b6ec62a1bcf508cefa80805b4a63ff6eb8793ae754bfb5f8a877"
    ),
    stock!(
        "2.0.0",
        "x4pro",
        5_377_104,
        "eec8b22b96202da31c91ec73f4af3fa9e3149658c3cf38dab7aa2b810ff34b44"
    ),
    stock!(
        "2.0.0",
        "x4c",
        5_364_592,
        "4e33ec8fa161f43715d420ec76bf5aac9b5e6560bd2339a1c48ca88fb157a816"
    ),
    stock!(
        "2.0.0",
        "sticky",
        5_269_760,
        "e8bc41dbd874142ec1e0479387b31088205232bac8c59fc83579b0b071233133"
    ),
    stock!(
        "2.0.0",
        "papermono",
        5_386_304,
        "ffb6ffdfab742fa12feaea5abf005648e6ad5de0399d65437ec478398ccf053b"
    ),
    stock!(
        "2.0.0",
        "metalio_eink4",
        5_369_840,
        "1ba32a62498f6079db95322833e12477e94f17cf6007320079d0292b6ec035b2"
    ),
    stock!(
        "2.0.0",
        "eego_a4",
        5_368_128,
        "2e22f004dba1470958c21f66fc77d6405e9b30c54dfe2d3c900d0aa0c95e8251"
    ),
    stock!(
        "2.0.0",
        "picco",
        5_386_144,
        "adf67272c0eb0546d9212b24e0b9e01b5f30268503a05c85d6e34aa26f491c8f"
    ),
    stock!(
        "2.1.0rc03",
        "x3-x4",
        5_418_704,
        "02394faefb1e34f360ec051acb6e58bb2f5992362ce492c00cb21ca5d7357260"
    ),
    stock!(
        "2.1.0rc03",
        "x4pro",
        5_322_512,
        "dbcd0b46e568ba146320777bef5d98559f3758cf3584f19076187758cda8309c"
    ),
    stock!(
        "2.1.0rc03",
        "x4c",
        5_300_256,
        "e26954b975c97b9f7bdfc3e5ddee420517384686d1a4c38312edc6834ecd5703"
    ),
    stock!(
        "2.1.0rc03",
        "sticky",
        5_202_688,
        "f109aa66f6713980d3a994b5c69a2fb9e15e2c74a85a335af8df08d376d44405"
    ),
    stock!(
        "2.1.0rc03",
        "papermono",
        5_320_624,
        "a120b9097e9a10b018a19e5d3b8577846cfe02d715b0369843f377d7b916e1da"
    ),
    stock!(
        "2.1.0rc03",
        "metalio_eink4",
        5_300_560,
        "8de8d5ccf076a91316a9b04c25a58da4ed8037ff421508b119fabb10da60b99f"
    ),
    stock!(
        "2.1.0rc03",
        "eego_a4",
        5_312_960,
        "07e2d8133b2980f050dcd7616b3e6fd3606bf2df25c781ba6cdce318f8c03551"
    ),
    stock!(
        "2.1.0rc03",
        "picco",
        5_324_064,
        "c10f2c9facddffa48c73cfe0da3f09efa007bd6340ab804ab0af1fbf09ffd409"
    ),
    stock!(
        "2.1.0rc03",
        "onepage",
        5_682_464,
        "b21db35b79644e4a18596caf12e1d076107d09c62e9fe9774a2df43f95ef4bf1"
    ),
    stock!(
        "2.1.0rc",
        "x3-x4",
        5_691_680,
        "0aa8b11a8590f41b704a8c2bc9eee3fe081ebcb7482b3904aa54e777b110cf30"
    ),
    Release {
        version: "crossink-v2.0.0",
        target: "x3-x4",
        file: "firmware-x3-x4-v2.0.0.bin",
        bytes: 6_302_752,
        sha256: "8cf11569f026b5a0d0136070b06b23c56ef3559285ad2db7b3d6467266718948",
    },
];

fn releases(s: &Status, firmware: Firmware) -> impl Iterator<Item = &'static Release> + Clone {
    let target = board::firmware_target(&s.device);
    RELEASES.iter().filter(move |release| {
        target == Some(release.target)
            && (firmware == Firmware::CrossInk) == (release.version == "crossink-v2.0.0")
    })
}

pub(super) fn supported_versions(s: &Status, firmware: Firmware) -> Vec<&'static str> {
    releases(s, firmware)
        .map(|release| release.version)
        .collect()
}

impl Wifi {
    pub(super) async fn stage_firmware(&self, s: &Status, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let requested = text(args, "target_version");
        let unsupported = || {
            Error::new(
                "FIRMWARE_UNSUPPORTED",
                "No verified release asset for this reader model and requested firmware version",
            )
        };
        let firmware = self
            .file_transfer_firmware(s, cancel)
            .await?
            .ok_or_else(unsupported)?;
        let candidates = releases(s, firmware).filter(|release| {
            release.version == requested || requested == "2.1.0rc" && release.version == "2.1.0rc03"
        });
        if candidates.clone().next().is_none() {
            return Err(unsupported());
        }
        let source = load_source(text(args, "local_path"), "firmware", cancel).await?;
        let digest = files::digest(&source.bytes);
        let release = candidates
            .into_iter()
            .find(|release| source.bytes.len() == release.bytes && digest == release.sha256)
            .ok_or_else(|| {
                Error::new(
                    "FIRMWARE_CHECKSUM_MISMATCH",
                    "The file does not match the published SHA-256 and size for this reader model",
                )
            })?;
        let path = format!("/firmware/{}", release.file);
        let asset = Asset::new(path.clone(), source.bytes);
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
