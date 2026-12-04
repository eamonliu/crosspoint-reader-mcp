pub(super) mod crossink;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Firmware {
    Stock,
    StockModern,
    CrossInk,
}

impl Firmware {
    pub(super) fn stock(self) -> bool {
        matches!(self, Self::Stock | Self::StockModern)
    }
}

fn stock_version(version: &str) -> Option<Firmware> {
    const TAG_COMMIT: &str = "d22703897a3af489b542b6a875cc132db15f7386";
    // The published release asset reports the build commit rather than the tag commit.
    const BUILD_COMMIT: &str = "a2b0d48b001b4ce3e9102f0800a816661014b3e3";
    let (number, hash) = version.split_once('+').unwrap_or((version, ""));
    let rc_label = number
        .strip_prefix("2.1.0rc")
        .is_some_and(|suffix| suffix.bytes().all(|b| b.is_ascii_digit()));
    let mislabeled_rc_asset = number == "2.0.0-rc"
        && hash.len() >= 7
        && (TAG_COMMIT.starts_with(hash) || BUILD_COMMIT.starts_with(hash));
    if rc_label || mislabeled_rc_asset {
        return Some(Firmware::StockModern);
    }
    let version = semver::Version::parse(version).ok()?;
    let prerelease = version.pre.as_str();
    if version.major != 2
        || !(prerelease.is_empty()
            || prerelease.strip_prefix("rc").is_some_and(|suffix| {
                suffix
                    .strip_prefix('.')
                    .unwrap_or(suffix)
                    .bytes()
                    .all(|b| b.is_ascii_digit())
            }))
    {
        return None;
    }
    Some(if version.minor >= 1 {
        Firmware::StockModern
    } else {
        Firmware::Stock
    })
}

const RECENT_PATH: &str = "/.crosspoint/recent.json";
const SNAPSHOT_LIMIT: usize = 6 * 1024 * 1024;
const CLIPPING_TEXT_LIMIT: usize = 4096;

#[derive(Deserialize)]
struct Recent {
    books: Vec<RecentBook>,
}

#[derive(Deserialize)]
struct RecentBook {
    path: String,
    title: Option<String>,
    author: Option<String>,
}

#[derive(Deserialize)]
struct Bookmark {
    xpath: Option<String>,
    percentage: Option<f64>,
    summary: Option<String>,
    name: Option<String>,
    si: Option<u16>,
    pc: Option<u16>,
    pp: Option<u16>,
    vo: Option<u32>,
    #[serde(default)]
    del: bool,
}

fn format_error() -> Error {
    Error::new(
        "UNSUPPORTED_FORMAT",
        "The reader's saved data is corrupted or uses an unsupported format",
    )
}

fn no_saved() -> Error {
    Error::new(
        "NO_SAVED_DATA",
        "The reader has no saved record for this request",
    )
}

// libstdc++ uses MurmurHash2 with seed 0xc70f6907 for std::hash<string> on 32-bit ESP targets.
pub(super) fn cache_hash(bytes: &[u8]) -> u32 {
    const M: u32 = 0x5bd1e995;
    let mut hash = 0xc70f6907 ^ bytes.len() as u32;
    let mut chunks = bytes.chunks_exact(4);
    for chunk in &mut chunks {
        let key = u32::from_le_bytes(chunk.try_into().unwrap()).wrapping_mul(M);
        hash = hash.wrapping_mul(M) ^ (key ^ (key >> 24)).wrapping_mul(M);
    }
    let tail = chunks.remainder();
    if !tail.is_empty() {
        let mut last = [0; 4];
        last[..tail.len()].copy_from_slice(tail);
        hash = (hash ^ u32::from_le_bytes(last)).wrapping_mul(M);
    }
    hash = (hash ^ (hash >> 13)).wrapping_mul(M);
    hash ^ (hash >> 15)
}

fn flatten_book(path: &str) -> String {
    path[1..]
        .rsplit_once('.')
        .expect("validated book extension")
        .0
        .replace('/', "_")
}

fn align_path(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn epub_progress(bytes: &[u8]) -> Result {
    if !matches!(bytes.len(), 4 | 6 | 10) {
        return Err(format_error());
    }
    let mut record = Bin(bytes);
    let spine = record.u16()?;
    let page = record.u16()?;
    let mut data = json!({"format":"epub","spine_index":spine});
    if page != u16::MAX {
        data["chapter_page_index"] = json!(page);
    }
    if !record.0.is_empty() {
        let pages = record.u16()?;
        if pages != 0 {
            data["chapter_page_count"] = json!(pages);
        }
    }
    if !record.0.is_empty() {
        let offset = record.u32()?;
        if offset != u32::MAX {
            data["visible_text_offset"] = json!(offset);
        }
    }
    Ok(data)
}

struct Bin<'a>(&'a [u8]);
impl<'a> Bin<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (read, left) = self.0.split_at_checked(n).ok_or_else(format_error)?;
        self.0 = left;
        Ok(read)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn utf8(&mut self, n: usize) -> Result<&'a str> {
        std::str::from_utf8(self.take(n)?).map_err(|_| format_error())
    }
    fn fixed_string(&mut self, len: usize) -> Result<&'a str> {
        let bytes = self.take(len)?;
        let raw = bytes.split(|b| *b == 0).next().unwrap_or_default();
        std::str::from_utf8(raw).map_err(|_| format_error())
    }

    fn sized_string(&mut self) -> Result<&'a str> {
        let n = self.u32()? as usize;
        if n > CLIPPING_TEXT_LIMIT {
            return Err(format_error());
        }
        self.utf8(n)
    }
}

fn verify_book_path(stored: &str, expected: &str) -> Result<()> {
    if stored != expected {
        return Err(Error::new(
            "READING_DATA_CONFLICT",
            "The saved record belongs to a different book path",
        ));
    }
    Ok(())
}

fn clipping_location(record: &mut Bin<'_>) -> Result {
    let spine = record.u16()?;
    let start = record.u16()?;
    let end = record.u16()?;
    let page_count = record.u16()?;
    let start_word = record.u16()?;
    let end_word = record.u16()?;
    let words = record.u16()?;
    let paragraph = record.u16()?;
    let timestamp = record.u32()?;
    let mut item = json!({"spine_index":spine,"start_page_index":start,"end_page_index":end,
        "chapter_page_count":page_count,"start_word_index":start_word,"end_word_index":end_word,"word_count":words});
    optional(
        &mut item,
        "paragraph_index",
        (paragraph != u16::MAX).then_some(paragraph),
    );
    optional(
        &mut item,
        "saved_unix_seconds",
        (timestamp != 0).then_some(timestamp),
    );
    Ok(item)
}

fn clipping_content(record: &mut Bin<'_>, version: u8, item: &mut Value) -> Result<()> {
    let chapter = record.fixed_string(48)?;
    let len = if version == 1 {
        record.u32()? as usize
    } else {
        usize::from(record.u16()?)
    };
    if len > CLIPPING_TEXT_LIMIT {
        return Err(format_error());
    }
    item["chapter_title"] = json!(chapter);
    item["text"] = json!(record.utf8(len)?);
    Ok(())
}

fn clippings(bytes: &[u8], path: &str, journal: &[u8]) -> Result {
    let mut record = Bin(bytes);
    let version = record.u8()?;
    let count = record.u16()?;
    if !(1..=4).contains(&version) || count > 1024 {
        return Err(format_error());
    }
    let title = record.sized_string()?;
    let author = record.sized_string()?;
    verify_book_path(record.sized_string()?, path)?;
    // The firmware applies complete 65-byte journal entries and ignores a torn final entry.
    let deleted: HashSet<_> = journal.chunks_exact(65).collect();
    let mut items = Vec::new();
    for _ in 0..count {
        let mut item = clipping_location(&mut record)?;
        if version >= 3 {
            record.take(4)?;
        }
        let mut start_offset = u32::MAX;
        let mut end_offset = u32::MAX;
        let mut removed = false;
        if version == 4 {
            start_offset = record.u32()?;
            end_offset = record.u32()?;
            record.take(9)?; // Sync revision and pending-upload flag.
            let id = record.take(65)?;
            removed = id[0] != 0 && deleted.contains(id);
        }
        clipping_content(&mut record, version, &mut item)?;
        if removed {
            continue;
        }
        optional(
            &mut item,
            "start_visible_text_offset",
            (start_offset != u32::MAX).then_some(start_offset),
        );
        optional(
            &mut item,
            "end_visible_text_offset",
            (end_offset != u32::MAX).then_some(end_offset),
        );
        items.push(item);
    }
    if !record.0.is_empty() {
        return Err(format_error());
    }
    Ok(json!({"title":title,"author":author,"schema_version":version,"clippings":items}))
}

fn bookmark_values(bytes: &[u8]) -> Result<Vec<Value>> {
    #[derive(Deserialize)]
    struct File {
        bookmarks: Vec<Bookmark>,
    }
    let data: File = serde_json::from_slice(bytes).map_err(|_| format_error())?;
    if data.bookmarks.len() > 4096 {
        return Err(format_error());
    }
    data.bookmarks
        .into_iter()
        .filter(|b| !b.del)
        .map(|b| {
            if b.xpath.is_none() && b.si.is_none() && b.percentage.is_none() {
                return Err(format_error());
            }
            let mut row = json!({});
            optional(&mut row, "xpath", b.xpath);
            optional(
                &mut row,
                "book_progress_fraction",
                b.percentage.filter(|p| (0.0..=1.0).contains(p)),
            );
            optional(&mut row, "summary", b.summary);
            optional(&mut row, "name", b.name);
            optional(&mut row, "spine_index", b.si);
            optional(&mut row, "chapter_page_count", b.pc);
            optional(&mut row, "chapter_page_index", b.pp);
            optional(&mut row, "visible_text_offset", b.vo);
            Ok(row)
        })
        .collect()
}

impl Wifi {
    pub(super) async fn file_transfer_firmware(
        &self,
        s: &Status,
        cancel: &CancellationToken,
    ) -> Result<Option<Firmware>> {
        let Some(stock) = stock_version(&s.version) else {
            return Ok(None);
        };
        let response = send(
            self.client.get(format!("{}/api/status-bars", s.origin)),
            cancel,
        )
        .await?;
        Ok(match response.status() {
            StatusCode::NOT_FOUND => Some(stock),
            StatusCode::OK
                if s.version == "2.0.0" && board::firmware_target(&s.device) == Some("x3-x4") =>
            {
                Some(Firmware::CrossInk)
            }
            _ => None,
        })
    }

    async fn with_backup(
        &self,
        s: &Status,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<(String, Vec<u8>)>> {
        if let Some(bytes) = self.read_record(s, path, SNAPSHOT_LIMIT, cancel).await? {
            return Ok(Some((path.to_owned(), bytes)));
        }
        let backup = format!("{path}.bak");
        Ok(self
            .read_record(s, &backup, SNAPSHOT_LIMIT, cancel)
            .await?
            .map(|bytes| (backup, bytes)))
    }

    pub(super) async fn read_record(
        &self,
        s: &Status,
        path: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>> {
        match self.download(s, path, cancel).await {
            Ok(response) => Ok(Some(
                read_body(response, limit, "UNSUPPORTED_FORMAT", cancel).await?,
            )),
            Err(e) if e.code == "FILE_NOT_FOUND" => Ok(None),
            Err(e) if e.code == "ACCESS_DENIED" => Err(Error::new(
                "ACCESS_DENIED",
                "The reader denied access to the saved file. Enable Show Hidden Files if required by the firmware",
            )),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn canonical_book(
        &self,
        s: &Status,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let target = book_target(args)?;
        let parts: Vec<_> = target[1..].split('/').collect();
        let mut path = "/".to_owned();
        for (i, part) in parts.iter().enumerate() {
            let matches: Vec<_> = self
                .directory(s, &path, cancel)
                .await?
                .into_iter()
                .filter(|e| align_path(&e.name, part))
                .collect();
            let [entry] = matches.as_slice() else {
                return Err(Error::new(
                    "FILE_NOT_FOUND",
                    "The reader book could not be located by an unambiguous SD path",
                ));
            };
            if entry.is_directory != (i + 1 < parts.len()) || !files::sd_component(&entry.name) {
                return Err(Error::new(
                    "FILE_NOT_FOUND",
                    "The reader book does not exist",
                ));
            }
            path = files::join(&path, &entry.name);
        }
        Ok(path)
    }

    pub(super) async fn check_mapping(
        &self,
        s: &Status,
        path: &str,
        kind: &str,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut dirs = vec!["/".to_owned()];
        let mut scans = 0;
        let cutoff = tokio::time::Instant::now() + Duration::from_secs(20);
        let key = (kind == "bookmark").then(|| flatten_book(path).to_lowercase());
        while let Some(dir) = dirs.pop() {
            if scans >= 512 || tokio::time::Instant::now() >= cutoff {
                return Err(Error::new(
                    "READING_DATA_SCOPE",
                    "The library is too large to verify this saved path safely",
                ));
            }
            scans += 1;
            for entry in self.directory(s, &dir, cancel).await? {
                if !files::sd_component(&entry.name) {
                    continue;
                }
                let candidate = files::join(&dir, &entry.name);
                if candidate.len() > 1024 {
                    continue;
                }
                if entry.is_directory {
                    if key.as_ref().is_none_or(|k| {
                        k.starts_with(&(candidate[1..].replace('/', "_").to_lowercase() + "_"))
                    }) {
                        dirs.push(candidate);
                    }
                    continue;
                }
                if candidate == path {
                    continue;
                }
                let ext = files::extension(&entry.name);
                let collision = if let Some(key) = &key {
                    ext == "epub" && flatten_book(&candidate).to_lowercase() == *key
                } else {
                    (ext == kind || kind == "xtc" && ext == "xtch")
                        && cache_hash(candidate.as_bytes()) == cache_hash(path.as_bytes())
                };
                if collision {
                    return Err(Error::new(
                        "READING_DATA_CONFLICT",
                        "Two books map to the same saved record",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) async fn reading(
        &self,
        s: &Status,
        name: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let firmware = self
            .file_transfer_firmware(s, cancel)
            .await?
            .ok_or_else(|| {
                Error::new(
                    "READING_DATA_UNSUPPORTED",
                    "This firmware does not report a supported saved reading format",
                )
            })?;
        if name == "epaper_list_recent_books" {
            let bytes = self
                .read_record(s, RECENT_PATH, 512 * 1024, cancel)
                .await?
                .ok_or_else(no_saved)?;
            let recent: Recent = serde_json::from_slice(&bytes).map_err(|_| format_error())?;
            let mut entries = Vec::new();
            let limit = args["limit"].as_u64().unwrap_or(20) as usize;
            for book in recent
                .books
                .into_iter()
                .filter(|b| files::sd_book(&b.path).is_ok())
                .take(limit)
            {
                check(cancel)?;
                let mut row = json!({"device_path":book.path});
                optional(&mut row, "title", book.title);
                optional(&mut row, "author", book.author);
                if flag(args, "check_exists", false) {
                    let entry = self.entry(s, &book.path, cancel).await;
                    match entry {
                        Ok(entry) => row["exists"] = json!(entry.is_some_and(|e| !e.is_directory)),
                        Err(e) if e.code == "DIRECTORY_INACCESSIBLE" => row["exists"] = Value::Null,
                        Err(e) => return Err(e),
                    }
                }
                entries.push(row);
            }
            if s.device_id.is_some() {
                self.identity(s, cancel).await?;
            }
            return Ok(completed(
                Some(s),
                json!({"source":RECENT_PATH,"books":entries,"order":"most_recent_first"}),
            ));
        }
        let path = self.canonical_book(s, args, cancel).await?;
        let ext = files::extension(&path);
        let format = match ext.as_str() {
            "epub" => "epub",
            "xtc" | "xtch" if name == "epaper_get_reading_progress" => "xtc",
            _ => {
                return Err(Error::new(
                    "UNSUPPORTED_FORMAT",
                    "Use an EPUB for bookmarks and clippings, or an EPUB or XTC for saved positions",
                ));
            }
        };
        let hash = cache_hash(path.as_bytes());
        let mut data = if firmware == Firmware::CrossInk {
            self.crossink_read(s, name, &path, format, cancel).await?
        } else {
            match name {
                "epaper_get_reading_progress" => {
                    let source = format!("/.crosspoint/{format}_{hash}/progress.bin");
                    let bytes = self
                        .read_record(s, &source, 10, cancel)
                        .await?
                        .ok_or_else(no_saved)?;
                    self.check_mapping(s, &path, format, cancel).await?;
                    let mut progress = if format == "epub" {
                        epub_progress(&bytes)?
                    } else {
                        let page = u32::from_le_bytes(
                            bytes.as_slice().try_into().map_err(|_| format_error())?,
                        );
                        json!({"format":"xtc","page_index":page})
                    };
                    progress["source"] = json!(source);
                    progress
                }
                "epaper_list_bookmarks" => {
                    let stem = flatten_book(&path);
                    if stem.len() > 250 {
                        return Err(format_error());
                    }
                    let source = format!("/.crosspoint/bookmarks/{stem}.json");
                    let bytes = self
                        .read_record(s, &source, SNAPSHOT_LIMIT, cancel)
                        .await?
                        .ok_or_else(no_saved)?;
                    self.check_mapping(s, &path, "bookmark", cancel).await?;
                    json!({"source":source,"bookmarks":bookmark_values(&bytes)?})
                }
                _ => {
                    let primary = format!("/.crosspoint/clippings/epub_{hash}.bin");
                    let (source, bytes) = self
                        .with_backup(s, &primary, cancel)
                        .await?
                        .ok_or_else(no_saved)?;
                    let journal = self
                        .read_record(s, &format!("{primary}.deleted"), 1024 * 1024, cancel)
                        .await?
                        .unwrap_or_default();
                    let mut data = clippings(&bytes, &path, &journal)?;
                    data["source"] = json!(source);
                    data
                }
            }
        };
        if s.device_id.is_some() {
            self.identity(s, cancel).await?;
        }
        check(cancel)?;
        data["device_path"] = json!(path);
        if name != "epaper_get_reading_progress" {
            let field = if name == "epaper_list_bookmarks" {
                "bookmarks"
            } else {
                "clippings"
            };
            let items = data[field].as_array_mut().unwrap();
            let count = items.len();
            let offset = (args["offset"].as_u64().unwrap_or(0) as usize).min(count);
            let limit = args["limit"].as_u64().unwrap_or(50) as usize;
            let end = (offset + limit).min(count);
            let page = items[offset..end].to_vec();
            data[field] = json!(page);
            data["total"] = json!(count);
            data["next_offset"] = json!((end < count).then_some(end));
            if let Some(name) = args["output_name"].as_str() {
                let fmt = args["format"].as_str().unwrap_or("json");
                let content = if fmt == "json" {
                    serde_json::to_string_pretty(&data).unwrap() + "\n"
                } else {
                    markdown(&data, field)
                };
                if files::extension(name) != if fmt == "json" { "json" } else { "md" } {
                    return Err(Error::new(
                        "EXPORT_FORMAT",
                        "Use a .json or .md filename that matches the requested format",
                    ));
                }
                data["exported"] = files::export(name, content.as_bytes(), cancel)?;
            }
        }
        Ok(completed(Some(s), data))
    }
}

fn markdown(data: &Value, field: &str) -> String {
    let heading = if field == "bookmarks" {
        "Bookmarks"
    } else {
        "Clippings"
    };
    let literal = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut out = format!("# {heading}\n\nBook\n\n    {}\n", text(data, "device_path"));
    for (index, record) in data[field].as_array().unwrap().iter().enumerate() {
        out.push_str(&format!("\n## {heading} entry {}\n\n", index + 1));
        let details: Vec<_> = record
            .as_object()
            .unwrap()
            .iter()
            .filter(|(key, _)| key.as_str() != "text")
            .map(|(key, value)| format!("    {key} = {value}\n"))
            .collect();
        out.push_str(&details.concat());
        if let Some(content) = record["text"].as_str() {
            out.push('\n');
            for line in content.lines() {
                out.push_str(&format!("> {}\n", literal(line)));
            }
        }
    }
    out
}
