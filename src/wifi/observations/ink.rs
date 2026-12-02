use super::*;
use std::collections::BTreeSet;
use time::{Month, macros::date};

const ROOT: &str = "/.crosspoint";
const BASE_DAY: i64 =
    (date!(2000 - 01 - 01).to_julian_day() - date!(1970 - 01 - 01).to_julian_day()) as i64;
const DAYS_IN_FORMAT: i64 =
    (date!(2100 - 01 - 01).to_julian_day() - date!(2000 - 01 - 01).to_julian_day()) as i64;
const MAX_DAILY_FILES: usize = 1024;
const GLOBAL_SIZES: &[usize] = &[0, 13, 17, 159, 175];
const BOOK_SIZES: &[usize] = &[0, 11, 12, 16, 69, 73, 75, 91];

fn invalid() -> Error {
    Error::new(
        "UNSUPPORTED_FORMAT",
        "No supported CrossInk statistics snapshot could be verified",
    )
}

fn no_saved() -> Error {
    Error::new(
        "NO_SAVED_DATA",
        "The reader has no saved CrossInk statistics for this request",
    )
}

fn directory_access(error: Error) -> Error {
    if error.code == "DIRECTORY_INACCESSIBLE" {
        Error::new(
            "ACCESS_DENIED",
            "Enable Show Hidden Files on CrossInk to access saved statistics",
        )
    } else {
        error
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn newer(seq: u32, previous: u32) -> bool {
    (seq.wrapping_sub(previous) as i32) > 0
}

fn origin_suffix(value: &str) -> bool {
    value == "_crossink-simulator"
        || value.strip_prefix("_crossink-").is_some_and(|id| {
            id.len() == 12
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

fn legacy_or_unique(mut origins: BTreeSet<&str>) -> Result<&str> {
    origins.remove("");
    match origins.len() {
        0 => Ok(""),
        1 => Ok(origins.pop_first().unwrap()),
        _ => Err(Error::new(
            "STATS_ORIGIN_AMBIGUOUS",
            "The SD card contains statistics saved by multiple readers",
        )),
    }
}

fn read_slot<'a>(
    bytes: &'a [u8],
    sizes: &[usize],
    versions: &[u8],
) -> Option<(Option<u32>, &'a [u8])> {
    let version = *bytes.first()?;
    if !versions.contains(&version) {
        return None;
    }
    let size = *sizes.get(usize::from(version))?;
    if bytes.len() == size {
        return Some((None, bytes));
    }
    (bytes.len() == size + 8 && crc32fast::hash(&bytes[..size + 4]) == u32_at(bytes, size + 4))
        .then(|| (Some(u32_at(bytes, size)), &bytes[..size]))
}

fn saved_date(bytes: &[u8], offset: usize) -> Option<String> {
    let year = i32::from(u16_at(bytes, offset));
    (2000..=2099).contains(&year).then_some(())?;
    Date::from_calendar_date(
        year,
        Month::try_from(bytes[offset + 2]).ok()?,
        bytes[offset + 3],
    )
    .ok()?
    .format(DATE_FORMAT)
    .ok()
}

fn snapshot(bytes: &[u8], book: bool) -> Value {
    let version = bytes[0];
    let mut data = json!({
        "schema_version":version,
        "scope":"saved_sd_snapshot",
        "captured_at":captured_at(),
        "session_count":if book {u32::from(u16_at(bytes,1))} else {u32_at(bytes,1)},
        "active_seconds":u32_at(bytes,if book {3} else {5}),
        "forward_pages":u32_at(bytes,if book {7} else {9})
    });
    if book {
        if version >= 2 {
            data["completed"] = json!(bytes[11] != 0);
        }
        if version >= 3 {
            data["average_seconds_per_forward_page"] = json!(u16_at(bytes, 12));
            data["pace_sample_count"] = json!(u16_at(bytes, 14));
        }
        if version >= 4 {
            optional(&mut data, "started_on", saved_date(bytes, 17));
            optional(&mut data, "finished_on", saved_date(bytes, 21));
        }
    } else {
        if version >= 2 {
            data["completed_books"] = json!(u32_at(bytes, 13));
        }
        if version >= 3 {
            data["longest_streak_days"] = json!(u16_at(bytes, 157));
        }
    }
    if book && version >= 4 || !book && version >= 3 {
        let offset = if book { 25 } else { 17 };
        let buckets = |names: &[&'static str], start| {
            names
                .iter()
                .enumerate()
                .map(|(i, &name)| (name, u32_at(bytes, start + 4 * i)))
                .collect::<BTreeMap<_, _>>()
        };
        data["time_of_day_seconds"] = json!(buckets(
            &["morning", "afternoon", "evening", "night"],
            offset
        ));
        data["weekday_seconds"] = json!(buckets(
            &[
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday",
                "sunday"
            ],
            offset + 16
        ));
    }
    data
}

fn known_stem<'a>(name: &'a str, stem: &str) -> Option<&'a str> {
    let (base, slot) = name.strip_prefix(stem)?.split_once(".bin")?;
    (matches!(slot, "" | ".bak" | ".tmp") && (base.is_empty() || origin_suffix(base)))
        .then_some(base)
}

fn fnv32(seed: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(seed, |hash, &b| {
        (hash ^ u32::from(b)).wrapping_mul(16_777_619)
    })
}

fn in_range(range: &DateRange, day: i64) -> bool {
    range.first.is_none_or(|first| day >= first) && range.last.is_none_or(|last| day <= last)
}

fn month_slot(name: &str) -> Option<(i64, usize)> {
    let (date, suffix) = name.split_once('.')?;
    if !matches!(suffix, "a.bin" | "b.bin") || date.len() != 7 {
        return None;
    }
    let date = Date::parse(&format!("{date}-01"), DATE_FORMAT).ok()?;
    if !(2000..=2099).contains(&date.year()) {
        return None;
    }
    let first = i64::from(date.to_julian_day() - date!(2000 - 01 - 01).to_julian_day());
    Some((first, date.month().length(date.year()) as usize))
}

fn legacy_day(name: &str) -> Option<i64> {
    let (day, suffix) = name.split_once('.')?;
    if !matches!(suffix, "bin" | "bin.bak" | "bin.tmp")
        || day.len() != 5
        || !day.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    day.parse::<i64>()
        .ok()
        .filter(|day| (0..DAYS_IN_FORMAT).contains(day))
}

fn month_counters(bytes: &[u8], first: i64, count: usize) -> Option<(u32, Vec<u32>)> {
    if bytes.len() != 264
        || !bytes.starts_with(b"\x02DR\0")
        || u32_at(bytes, 4) != first as u32
        || u32_at(bytes, 260) != fnv32(2_166_136_261, &bytes[..260])
    {
        return None;
    }
    let mut daily = Vec::with_capacity(count);
    for i in 0..31 {
        let seconds = u32_at(bytes, 12 + i * 8);
        let uploaded = u32_at(bytes, 16 + i * 8);
        if uploaded > seconds || i >= count && seconds != 0 {
            return None;
        }
        if i < count {
            daily.push(seconds);
        }
    }
    Some((u32_at(bytes, 8), daily))
}

fn legacy_counter(bytes: &[u8], day: i64) -> Option<u32> {
    (bytes.len() == 13
        && bytes[0] == 1
        && u32_at(bytes, 5) <= u32_at(bytes, 1)
        && u32_at(bytes, 9) == fnv32(2_166_136_261 ^ day as u32, &bytes[..9]))
    .then(|| u32_at(bytes, 1))
}

impl Wifi {
    async fn ink_snapshot(
        &self,
        s: &Status,
        root: &str,
        entries: &[Entry],
        book: bool,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let stems: &[(&str, &[u8])] = if book {
            &[
                ("stats_v7", &[7]),
                ("stats_v6", &[6]),
                ("stats_v5", &[5]),
                ("stats_v4", &[4]),
                ("stats", &[1, 2, 3]),
            ]
        } else {
            &[("global_stats", &[1, 2, 3, 4])]
        };
        let origins = entries
            .iter()
            .filter(|e| !e.is_directory)
            .flat_map(|e| {
                stems
                    .iter()
                    .filter_map(|(stem, _)| known_stem(&e.name, stem))
            })
            .collect();
        let origin = legacy_or_unique(origins)?;
        let sizes = if book { BOOK_SIZES } else { GLOBAL_SIZES };
        let mut seen = false;
        for &(stem, versions) in stems {
            let base = format!("{stem}{origin}.bin");
            let mut selected: Option<(Option<u32>, usize, Vec<u8>)> = None;
            for (priority, suffix) in ["", ".tmp", ".bak"].into_iter().enumerate() {
                let file = format!("{base}{suffix}");
                if !entries.iter().any(|e| !e.is_directory && e.name == file) {
                    continue;
                }
                seen = true;
                let path = files::join(root, &file);
                let Some(bytes) = self.read_record(s, &path, 184, cancel).await? else {
                    continue;
                };
                let Some((sequence, payload)) = read_slot(&bytes, sizes, versions) else {
                    continue;
                };
                if suffix == ".tmp" && sequence.is_some() {
                    continue;
                }
                let replace = match (&selected, sequence) {
                    (None, _) | (Some((None, _, _)), Some(_)) => true,
                    (Some((Some(previous), _, _)), Some(seq)) => newer(seq, *previous),
                    _ => false,
                };
                if replace {
                    selected = Some((sequence, priority, payload.to_vec()));
                }
            }
            if let Some((sequence, priority, payload)) = selected {
                let mut data = snapshot(&payload, book);
                data["source"] = json!(format!("crossink_{stem}"));
                data["recovery_slot"] = json!(priority != 0);
                data["checksum_verified"] = json!(sequence.is_some());
                return Ok(data);
            }
        }
        Err(if seen { invalid() } else { no_saved() })
    }

    async fn ink_daily(
        &self,
        s: &Status,
        root: &[Entry],
        range: &DateRange,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let stem = "daily_reading";
        let mut origins = BTreeSet::new();
        for entry in root {
            if entry.is_directory
                && let Some(suffix) = entry.name.strip_prefix(stem)
                && (suffix.is_empty() || origin_suffix(suffix))
            {
                origins.insert(suffix);
            }
        }
        if origins.is_empty() {
            return Err(no_saved());
        }
        let origin = legacy_or_unique(origins)?;
        let dir = format!("{ROOT}/{stem}{origin}");
        let entries = self
            .directory(s, &dir, cancel)
            .await
            .map_err(directory_access)?;
        let mut months = BTreeMap::<i64, (u32, Vec<u32>)>::new();
        let mut legacy = BTreeMap::<i64, u32>::new();
        let (mut requested, mut invalid_files, mut seen) = (0, 0, 0);
        // Sort two-slot names so equal generations consistently prefer slot A.
        let mut entries = entries;
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        for entry in entries.iter().filter(|e| !e.is_directory) {
            let month = month_slot(&entry.name);
            let day = legacy_day(&entry.name);
            if month.is_none() && day.is_none() {
                continue;
            }
            seen += 1;
            if !month.is_some_and(|(start, n)| {
                (0..n).any(|i| in_range(range, BASE_DAY + start + i as i64))
            }) && !day.is_some_and(|day| in_range(range, BASE_DAY + day))
            {
                continue;
            }
            requested += 1;
            if requested > MAX_DAILY_FILES {
                return Err(Error::new(
                    "READING_DATA_SCOPE",
                    "Use a shorter date range to read this many daily files",
                ));
            }
            let path = files::join(&dir, &entry.name);
            let Some(bytes) = self.read_record(s, &path, 264, cancel).await? else {
                invalid_files += 1;
                continue;
            };
            if let Some((first, count)) = month
                && let Some((sequence, values)) = month_counters(&bytes, first, count)
            {
                if months
                    .get(&first)
                    .is_none_or(|(prev, _)| newer(sequence, *prev))
                {
                    months.insert(first, (sequence, values));
                }
            } else if let Some(day) = day
                && let Some(value) = legacy_counter(&bytes, day)
            {
                legacy
                    .entry(day)
                    .and_modify(|n| *n = (*n).max(value))
                    .or_insert(value);
            } else {
                invalid_files += 1;
            }
        }
        if seen == 0 {
            return Err(no_saved());
        }
        if requested > 0 && legacy.is_empty() && months.is_empty() {
            return Err(invalid());
        }
        for (first, (_, values)) in months {
            for (i, seconds) in values.into_iter().enumerate() {
                legacy
                    .entry(first + i as i64)
                    .and_modify(|n| *n = (*n).max(seconds))
                    .or_insert(seconds);
            }
        }
        let mut seconds = 0u64;
        let daily: Vec<_> = legacy
            .into_iter()
            .filter(|&(day, secs)| secs > 0 && in_range(range, BASE_DAY + day))
            .map(|(day, secs)| {
                seconds += u64::from(secs);
                json!({"date":date_label(BASE_DAY+day),"active_seconds":secs})
            })
            .collect();
        Ok(
            json!({"source":"crossink_daily_reading","scope":"saved_sd_snapshot","captured_at":captured_at(),
            "active_seconds":seconds,"daily":daily,"invalid_files":invalid_files,"partial":invalid_files>0}),
        )
    }

    pub(super) async fn ink_statistics(
        &self,
        s: &Status,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let range = DateRange::parse(args)?;
        let dated = range.first.is_some() || range.last.is_some();
        let book = args["device_path"].is_string();
        if dated && book {
            return Err(Error::new(
                "STATS_FILTER_UNSUPPORTED",
                "CrossInk stores date-specific statistics at reader level only",
            ));
        }
        let root = self
            .directory(s, ROOT, cancel)
            .await
            .map_err(directory_access)?;
        let mut data = if book {
            let book_path = self.canonical_book(s, args, cancel).await?;
            let extension = files::extension(&book_path);
            let legacy = reading::cache_hash(book_path.as_bytes());
            let primary = match extension.as_str() {
                "epub" => format!("epub_{}", reading::crossink::fnv64(&book_path)),
                "xtc" | "xtch" => format!("xtc_{legacy}"),
                _ => {
                    return Err(Error::new(
                        "READING_DATA_UNSUPPORTED",
                        "CrossInk saves per-book statistics for EPUB and XTC",
                    ));
                }
            };
            let has = |name: &str| root.iter().any(|e| e.is_directory && e.name == name);
            let folder = if has(&primary) {
                primary
            } else if extension == "epub" {
                format!("epub_{legacy}")
            } else {
                return Err(no_saved());
            };
            if !has(&folder) {
                return Err(no_saved());
            }
            if folder == format!("epub_{legacy}") || extension != "epub" {
                self.check_mapping(
                    s,
                    &book_path,
                    if extension == "epub" { "epub" } else { "xtc" },
                    cancel,
                )
                .await?;
            }
            let dir = files::join(ROOT, &folder);
            let mut data = self
                .ink_snapshot(
                    s,
                    &dir,
                    &self
                        .directory(s, &dir, cancel)
                        .await
                        .map_err(directory_access)?,
                    true,
                    cancel,
                )
                .await?;
            data["device_path"] = json!(book_path);
            data
        } else if dated {
            self.ink_daily(s, &root, &range, cancel).await?
        } else {
            self.ink_snapshot(s, ROOT, &root, false, cancel).await?
        };
        optional(&mut data, "start_date", range.first.map(date_label));
        optional(&mut data, "end_date", range.last.map(date_label));
        if s.device_id.is_some() {
            self.identity(s, cancel).await?;
        }
        if let Some(output) = args["output_name"].as_str() {
            if files::extension(output) != "json" {
                return Err(Error::new(
                    "EXPORT_FORMAT",
                    "Use a .json filename for the statistics export",
                ));
            }
            let serialized = serde_json::to_string_pretty(&data).unwrap() + "\n";
            data["exported"] = files::export(output, serialized.as_bytes(), cancel)?;
        }
        Ok(completed(Some(s), data))
    }
}
