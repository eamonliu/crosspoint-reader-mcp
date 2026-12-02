use super::*;

pub(in crate::wifi) fn fnv64(path: &str) -> u64 {
    path.bytes().fold(14_695_981_039_346_656_037, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(1_099_511_628_211)
    })
}

fn ink_slot(bytes: &[u8]) -> Result<(Option<u32>, Value)> {
    if bytes.len() != 20 {
        return Ok((None, epub_progress(bytes)?));
    }
    let mut tail = Bin(&bytes[10..]);
    let marker = tail.u8()?;
    let flags = tail.u8()?;
    let sequence = tail.u32()?;
    let crc = tail.u32()?;
    if marker != 0xc5 || flags > 1 || crc32fast::hash(&bytes[..16]) != crc {
        return Err(format_error());
    }
    let mut data = epub_progress(if flags == 1 {
        &bytes[..10]
    } else {
        &bytes[..6]
    })?;
    data["schema_version"] = json!(1);
    Ok((Some(sequence), data))
}

fn select_slot(mut slots: Vec<(String, Vec<u8>)>) -> Result {
    if slots.is_empty() {
        return Err(no_saved());
    }
    let mut selected: Option<(Option<u32>, Value)> = None;
    for (path, bytes) in slots.drain(..) {
        let Ok((seq, mut data)) = ink_slot(&bytes) else {
            continue;
        };
        let replace = selected
            .as_ref()
            .is_none_or(|(current, _)| match (current, seq) {
                (None, Some(_)) => true,
                (Some(current), Some(seq)) => (seq.wrapping_sub(*current) as i32) > 0,
                _ => false,
            });
        if replace {
            data["source"] = json!(path);
            selected = Some((seq, data));
        }
    }
    selected.map(|(_, data)| data).ok_or_else(format_error)
}

fn crossink_bookmarks(bytes: &[u8], path: &str) -> Result<(u8, Vec<Value>)> {
    let mut input = Bin(bytes);
    let version = input.u8()?;
    let count = match version {
        2 => u16::from(input.u8()?),
        3..=5 => input.u16()?,
        _ => return Err(format_error()),
    };
    input.sized_string()?;
    input.sized_string()?;
    verify_book_path(input.sized_string()?, path)?;
    if count > 1024 {
        return Err(format_error());
    }
    let mut rows = Vec::new();
    for _ in 0..count {
        let spine = input.u16()?;
        let fraction = f32::from_bits(input.u32()?);
        let timestamp = input.u32()?;
        let chapter = input.fixed_string(48)?;
        if !(0.0..=1.0).contains(&fraction) {
            return Err(format_error());
        }
        let mut row = json!({"spine_index":spine,"chapter_progress_fraction":fraction,"chapter_title":chapter});
        optional(
            &mut row,
            "saved_unix_seconds",
            (timestamp != 0).then_some(timestamp),
        );
        if version >= 4 {
            let paragraph = input.u16()?;
            optional(
                &mut row,
                "paragraph_index",
                (paragraph != u16::MAX).then_some(paragraph),
            );
        }
        if version >= 5 {
            row["summary"] = json!(input.fixed_string(64)?);
        }
        rows.push(row);
    }
    if !input.0.is_empty() {
        return Err(format_error());
    }
    Ok((version, rows))
}

fn crossink_clippings(bytes: &[u8], path: &str) -> Result {
    let mut input = Bin(bytes);
    let version = input.u8()?;
    let count = input.u16()?;
    if !(1..=7).contains(&version) || count > 1024 {
        return Err(format_error());
    }
    let title = input.sized_string()?;
    let author = input.sized_string()?;
    verify_book_path(input.sized_string()?, path)?;
    if version >= 5 {
        let deleted = input.u16()?;
        if deleted > 1024 {
            return Err(format_error());
        }
        for _ in 0..deleted {
            let len = input.u32()? as usize;
            if len == 0 || len > if version >= 6 { 80 } else { 64 } || version >= 6 && len <= 16 {
                return Err(format_error());
            }
            input.take(len)?;
        }
    }
    let mut rows = Vec::new();
    for _ in 0..count {
        let mut row = clipping_location(&mut input)?;
        if version >= 3 {
            input.take(4)?;
        }
        if version >= 4 {
            input.take(2)?;
        }
        if version >= 7 {
            let start = input.u32()?;
            let end = input.u32()?;
            if start < end && end != u32::MAX {
                row["start_source_offset"] = json!(start);
                row["end_source_offset"] = json!(end);
            }
        }
        if version >= 5 {
            let len = input.u32()? as usize;
            if len > 80 {
                return Err(format_error());
            }
            input.take(len)?;
            let flags = input.u8()?;
            if flags > if version >= 6 { 3 } else { 1 }
                || (if flags & 2 != 0 { len <= 16 } else { len > 64 })
            {
                return Err(format_error());
            }
        }
        clipping_content(&mut input, version, &mut row)?;
        rows.push(row);
    }
    if !input.0.is_empty() {
        return Err(format_error());
    }
    Ok(json!({"title":title,"author":author,"schema_version":version,"clippings":rows}))
}

impl Wifi {
    async fn ink_slots(
        &self,
        s: &Status,
        folder: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let mut slots = Vec::new();
        for name in ["progress.bin", "progress.bin.bak"] {
            let path = files::join(folder, name);
            match self.read_record(s, &path, 20, cancel).await {
                Ok(Some(bytes)) => slots.push((path, bytes)),
                Ok(None) => {}
                Err(error) if error.code == "UNSUPPORTED_FORMAT" => slots.push((path, Vec::new())),
                Err(error) => return Err(error),
            }
        }
        Ok(slots)
    }

    pub(super) async fn crossink_read(
        &self,
        s: &Status,
        name: &str,
        path: &str,
        format: &str,
        cancel: &CancellationToken,
    ) -> Result {
        let legacy = cache_hash(path.as_bytes());
        if name == "epaper_get_reading_progress" {
            if format == "xtc" {
                let source = format!("/.crosspoint/xtc_{legacy}/progress.bin");
                let bytes = self
                    .read_record(s, &source, 4, cancel)
                    .await?
                    .ok_or_else(no_saved)?;
                self.check_mapping(s, path, "xtc", cancel).await?;
                let page = u32::from_le_bytes(bytes.try_into().map_err(|_| format_error())?);
                return Ok(json!({"format":"xtc","page_index":page,"source":source}));
            }
            let folder = format!("/.crosspoint/epub_{}", fnv64(path));
            let slots = self.ink_slots(s, &folder, cancel).await?;
            if slots.is_empty() && self.entry(s, &folder, cancel).await?.is_none() {
                let legacy_dir = format!("/.crosspoint/epub_{legacy}");
                let slots = self.ink_slots(s, &legacy_dir, cancel).await?;
                if !slots.is_empty() {
                    self.check_mapping(s, path, "epub", cancel).await?;
                }
                return select_slot(slots);
            }
            return select_slot(slots);
        }
        let crc = crc32fast::hash(path.as_bytes());
        let bookmarks = name == "epaper_list_bookmarks";
        let folder = if bookmarks { "bookmarks" } else { "clippings" };
        let filename = |key| format!("/.crosspoint/{folder}/epub_{key}.bin");
        let current = self.with_backup(s, &filename(crc), cancel).await?;
        if !bookmarks {
            let (source, bytes) = if let Some(record) = current {
                record
            } else {
                self.with_backup(s, &filename(legacy), cancel)
                    .await?
                    .ok_or_else(no_saved)?
            };
            let mut data = crossink_clippings(&bytes, path)?;
            data["source"] = json!(source);
            return Ok(data);
        }
        let older = if legacy == crc {
            None
        } else {
            self.with_backup(s, &filename(legacy), cancel).await?
        };
        let mut sources = Vec::new();
        let mut rows = Vec::new();
        let mut schema = None;
        for (source, bytes) in current.into_iter().chain(older) {
            let (version, saved) = crossink_bookmarks(&bytes, path)?;
            schema.get_or_insert(version);
            sources.push(source);
            for row in saved {
                let duplicate = rows.iter().any(|other: &Value| {
                    other["spine_index"] == row["spine_index"]
                        && other["chapter_progress_fraction"] == row["chapter_progress_fraction"]
                });
                if !duplicate {
                    rows.push(row);
                }
            }
        }
        if sources.is_empty() {
            return Err(no_saved());
        }
        Ok(json!({"source":sources[0],"sources":sources,"schema_version":schema,"bookmarks":rows}))
    }
}
