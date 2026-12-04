use super::{assets::Asset, *};
use std::io::Read;

const ROOT: &str = "/dictionaries";
const SETTING: &str = "dictionaryName";

fn invalid() -> Error {
    Error::new(
        "DICTIONARY_FORMAT",
        "Use a matching StarDict .idx and .dict or .dict.dz with valid 32-bit offsets",
    )
}

fn stem(name: &str, suffix: &str) -> Result<String> {
    name.to_ascii_lowercase()
        .strip_suffix(suffix)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(invalid)
}

fn check_entries(
    mut entries: &[u8],
    definition_size: usize,
    cancel: &CancellationToken,
) -> Result<usize> {
    let mut count = 0;
    while !entries.is_empty() {
        if count % 1024 == 0 {
            check(cancel)?;
        }
        let term = entries
            .iter()
            .take(1025)
            .position(|&b| b == 0)
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?;
        std::str::from_utf8(&entries[..term]).map_err(|_| invalid())?;
        let row = entries.get(term + 1..term + 9).ok_or_else(invalid)?;
        let offset = u32::from_be_bytes(row[..4].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(row[4..].try_into().unwrap()) as usize;
        if offset
            .checked_add(length)
            .is_none_or(|end| end > definition_size)
        {
            return Err(invalid());
        }
        entries = &entries[term + 9..];
        count += 1;
    }
    if count == 0 {
        return Err(invalid());
    }
    Ok(count)
}

fn check_synonyms(mut entries: &[u8], count: usize, cancel: &CancellationToken) -> Result<usize> {
    let mut synonyms = 0;
    while !entries.is_empty() {
        if synonyms % 1024 == 0 {
            check(cancel)?;
        }
        let term = entries
            .iter()
            .take(1025)
            .position(|&b| b == 0)
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?;
        std::str::from_utf8(&entries[..term]).map_err(|_| invalid())?;
        let row = entries.get(term + 1..term + 5).ok_or_else(invalid)?;
        let index = u32::from_be_bytes(row.try_into().unwrap()) as usize;
        if index >= count {
            return Err(invalid());
        }
        entries = &entries[term + 5..];
        synonyms += 1;
    }
    Ok(synonyms)
}

fn check_metadata(contents: &[u8], words: usize, idx_size: usize, synonyms: usize) -> Result<()> {
    let text = std::str::from_utf8(contents).map_err(|_| invalid())?;
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("StarDict's dict ifo file") {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    for (key, value) in lines.filter_map(|l| l.split_once('=')) {
        if !seen.insert(key) {
            return Err(invalid());
        }
        let size = value.parse::<usize>().ok();
        let ok = match key {
            "version" => matches!(value, "2.4.2" | "3.0.0"),
            "idxoffsetbits" => value == "32",
            "wordcount" => size == Some(words),
            "idxfilesize" => size == Some(idx_size),
            "synwordcount" => size == Some(synonyms),
            _ => true,
        };
        if !ok {
            return Err(invalid());
        }
    }
    Ok(())
}

fn dictzip_size(bytes: &[u8], cancel: &CancellationToken) -> Result<usize> {
    if bytes.len() < 22 || bytes[3] & 4 == 0 {
        return Err(invalid());
    }
    let len = usize::from(u16::from_le_bytes(bytes[10..12].try_into().unwrap()));
    let mut extras = bytes.get(12..12 + len).ok_or_else(invalid)?;
    let mut layout = None;
    while !extras.is_empty() {
        let header = extras.get(..4).ok_or_else(invalid)?;
        let size = usize::from(u16::from_le_bytes(header[2..4].try_into().unwrap()));
        let (part, rest) = extras[4..].split_at_checked(size).ok_or_else(invalid)?;
        extras = rest;
        if &header[..2] != b"RA" {
            continue;
        }
        if part.len() < 6 || layout.is_some() {
            return Err(invalid());
        }
        let word = |i| usize::from(u16::from_le_bytes(part[i..i + 2].try_into().unwrap()));
        let (version, width, count) = (word(0), word(2), word(4));
        if version != 1
            || width == 0
            || count == 0
            || part.len() != 6 + 2 * count
            || (0..count).any(|i| word(6 + 2 * i) == 0)
        {
            return Err(invalid());
        }
        let compressed: usize = (0..count).map(|i| word(6 + 2 * i)).sum();
        layout = Some((width, count, compressed));
    }
    let (width, count, compressed) = layout.ok_or_else(invalid)?;
    let mut header_end = 12 + len;
    for flag in [8, 16] {
        if bytes[3] & flag != 0 {
            let terminal = bytes
                .get(header_end..)
                .and_then(|rest| rest.iter().position(|&b| b == 0))
                .ok_or_else(invalid)?;
            header_end += terminal + 1;
        }
    }
    if bytes[3] & 2 != 0 {
        header_end += 2;
    }
    if compressed > bytes.len().saturating_sub(header_end + 8) {
        return Err(invalid());
    }
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let mut temp = [0; 32768];
    let mut size = 0;
    loop {
        check(cancel)?;
        let n = decoder.read(&mut temp).map_err(|_| invalid())?;
        if n == 0 {
            break;
        }
        size += n;
        if size > 256 * 1024 * 1024 {
            return Err(invalid());
        }
    }
    if size == 0 || size.div_ceil(width) != count {
        return Err(invalid());
    }
    Ok(size)
}

async fn prepare(args: &Value, folder: &str, cancel: &CancellationToken) -> Result<Vec<Asset>> {
    let index = load_source(text(args, "idx_path"), "dicts", cancel).await?;
    let definitions = load_source(text(args, "dict_path"), "dicts", cancel).await?;
    let dict_suffix = if definitions.name.to_ascii_lowercase().ends_with(".dict.dz") {
        ".dict.dz"
    } else {
        ".dict"
    };
    let prefix = stem(&index.name, ".idx")?;
    if stem(&definitions.name, dict_suffix)? != prefix {
        return Err(invalid());
    }
    let mut sources = vec![(dict_suffix, definitions), (".idx", index)];
    for (arg, suffix) in [("ifo_path", ".ifo"), ("syn_path", ".syn")] {
        if let Some(path) = args[arg].as_str() {
            let source = load_source(path, "dicts", cancel).await?;
            if stem(&source.name, suffix)? != prefix {
                return Err(invalid());
            }
            sources.push((suffix, source));
        }
    }
    let folder = folder.to_owned();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let dictionary = &sources[0].1.bytes;
        let size = if dict_suffix == ".dict.dz" {
            dictzip_size(dictionary, &cancel)?
        } else {
            dictionary.len()
        };
        let idx = &sources[1].1.bytes;
        let words = check_entries(idx, size, &cancel)?;
        let synonyms = sources
            .iter()
            .find(|(suffix, _)| *suffix == ".syn")
            .map(|(_, src)| check_synonyms(&src.bytes, words, &cancel))
            .transpose()?
            .unwrap_or(0);
        if let Some((_, metadata)) = sources.iter().find(|(suffix, _)| *suffix == ".ifo") {
            if metadata.bytes.len() > 65536 {
                return Err(invalid());
            }
            check_metadata(&metadata.bytes, words, idx.len(), synonyms)?;
        }
        // Upload the index last so the reader cannot register an incomplete dictionary.
        sources.rotate_left(2);
        Ok(sources
            .into_iter()
            .map(|(suffix, source)| Asset::new(format!("{folder}/{prefix}{suffix}"), source.bytes))
            .collect())
    })
    .await
    .map_err(|_| invalid())?
}

impl Wifi {
    pub(super) async fn install_dictionary(
        &self,
        s: &Status,
        args: &Value,
        ctx: &Context,
    ) -> Result {
        let cancel = &ctx.cancel;
        let name = text(args, "dictionary_name");
        files::relative(name, None)?;
        let unsupported = || {
            Error::new(
                "DICTIONARY_UNSUPPORTED",
                "Dictionary installation requires a supported reader dictionary registry",
            )
        };
        let firmware = self
            .file_transfer_firmware(s, cancel)
            .await?
            .ok_or_else(unsupported)?;
        if s.device_id.is_none() {
            return Err(missing_id());
        }
        let is_ink = firmware == reading::Firmware::CrossInk;
        if !is_ink {
            let settings = self.settings(s, true, cancel).await?;
            // Stock CrossPoint omits dictionaryName until the first dictionary is installed.
            if settings
                .iter()
                .any(|setting| setting.key == SETTING && setting.enum_matches(name) > 0)
            {
                return Err(target_exists());
            }
        }
        let mut root = ROOT.to_owned();
        if is_ink {
            // The hidden root takes priority even when it contains no usable dictionaries.
            let response = send(
                self.client
                    .get(format!("{}/api/files", s.origin))
                    .query(&[("path", "/.dictionaries")]),
                cancel,
            )
            .await?;
            if response.status() == StatusCode::FORBIDDEN {
                return Err(Error::new(
                    "ACCESS_DENIED",
                    "Enable Show Hidden Files on the reader to identify the active dictionary root",
                ));
            }
            if let Some(entry) = self
                .entry(s, "/.dictionaries", cancel)
                .await?
                .filter(|entry| entry.is_directory)
            {
                root = files::join("/", &entry.name);
            }
        }
        let folder = files::join(&root, name);
        let assets = prepare(args, &folder, cancel).await?;
        let existing = if self
            .entry(s, &root, cancel)
            .await?
            .is_some_and(|e| e.is_directory)
        {
            self.entry(s, &folder, cancel).await?
        } else {
            None
        };
        if existing.as_ref().is_some_and(|e| !e.is_directory) {
            return Err(target_exists());
        }
        // The registry ignores folders containing multiple index stems.
        if existing.is_some() {
            for entry in self.directory(s, &folder, cancel).await? {
                if !assets.iter().any(|asset| {
                    files::split(&asset.path)
                        .1
                        .eq_ignore_ascii_case(&entry.name)
                }) {
                    return Err(target_exists());
                }
            }
        }
        self.ensure_folders(s, &folder, cancel).await?;
        let mut data =
            json!({"dictionary":name,"files":[],"registered":false,"activation":"not_requested"});
        if let Err(error) = self
            .install_assets(s, assets, ctx, &mut data["files"])
            .await
        {
            return Ok(error.annotate(completed(Some(s), data)));
        }
        if is_ink {
            data["registered"] = Value::Null;
            data["activation"] = json!("select_on_device");
            data["pending_device_confirmation"] = json!(true);
            return Ok(completed(Some(s), data));
        }
        let label = json!(name);
        let registered: Result<i64> = async {
            let settings = self.settings(s, true, cancel).await?;
            let wire = settings
                .iter()
                .find(|x| x.key == SETTING)
                .and_then(|x| x.wire(&label))
                .filter(|x| *x > 0)
                .ok_or_else(|| {
                    Error::unknown(
                        "DICTIONARY_UNREGISTERED",
                        "Files are verified but the reader has not registered this dictionary",
                    )
                })?;
            self.identity(s, cancel).await?;
            Ok(wire)
        }
        .await;
        let wire = match registered {
            Ok(wire) => wire,
            Err(error) => return Ok(error.annotate(completed(Some(s), data))),
        };
        data["registered"] = json!(true);
        if flag(args, "activate_now", false) {
            data["activation"] = json!("unverified");
            match self.post_settings(s,&json!({(SETTING):wire}),cancel).await {
                Ok(settings) if settings.iter().any(|item|item.key == SETTING && item.observed() == Some(label.clone())) => {
                    data["activation"] = json!("verified");
                }
                _ => return Ok(Error::unknown("DICTIONARY_ACTIVATION_UNVERIFIED",
                    "The dictionary files are verified. Check the reader's active dictionary before retrying")
                    .annotate(completed(Some(s),data))),
            }
        }
        Ok(completed(Some(s), data))
    }
}
