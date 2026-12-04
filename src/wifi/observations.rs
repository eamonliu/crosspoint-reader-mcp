mod ink;

use super::*;
use serde::Serialize;
use std::collections::BTreeMap;
use time::{
    Date, OffsetDateTime, format_description::well_known::Rfc3339, macros::format_description,
};

const SESSION_PATH: &str = "/.crosspoint/reading_sessions.jsonl";
const VOCABULARY_PATH: &str = "/Vocabulary.txt";
const MAX_LOG_BYTES: usize = 32 * 1024 * 1024;
const DAY: i64 = 86400;
const DATE_FORMAT: &[time::format_description::FormatItem<'_>] =
    format_description!("[year]-[month]-[day]");

#[derive(Deserialize)]
struct Session {
    start: i64,
    secs: u32,
    tz: i16,
    from: u16,
    to: u16,
    path: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Vocabulary {
    #[serde(rename = "v")]
    version: u8,
    id: String,
    timestamp: Option<u32>,
    word: String,
    headword: String,
    definition: String,
    definition_truncated: bool,
    title: String,
    author: String,
    series: String,
    series_index: Option<f32>,
    chapter: String,
    page: u16,
    spine: u16,
    start_offset: Option<u32>,
}

struct Log<T> {
    items: Vec<T>,
    invalid_lines: usize,
    incomplete_tail: bool,
}

fn parse_log<T: DeserializeOwned>(
    bytes: &[u8],
    max_line: usize,
    valid: impl Fn(&T) -> bool,
    cancel: &CancellationToken,
) -> Result<Log<T>> {
    let mut log = Log {
        items: Vec::new(),
        invalid_lines: 0,
        incomplete_tail: false,
    };
    for (i, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        if i % 1024 == 0 {
            check(cancel)?;
        }
        let Some(line) = line.strip_suffix(b"\n") else {
            log.incomplete_tail = true;
            break;
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if line.len() <= max_line
            && let Ok(record) = serde_json::from_slice(line)
            && valid(&record)
        {
            log.items.push(record);
        } else {
            log.invalid_lines += 1;
        }
    }
    if log.items.is_empty() && log.invalid_lines > 0 {
        return Err(Error::new(
            "UNSUPPORTED_FORMAT",
            "The saved log contains no supported records",
        ));
    }
    Ok(log)
}

fn format_time(unix: i64) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(unix)
        .ok()?
        .format(&Rfc3339)
        .ok()
}
fn captured_at() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("valid UTC timestamp")
}
fn date_label(day: i64) -> String {
    OffsetDateTime::from_unix_timestamp(day * DAY)
        .expect("bounded date")
        .date()
        .format(DATE_FORMAT)
        .expect("date format")
}

#[derive(Default)]
struct DateRange {
    first: Option<i64>,
    last: Option<i64>,
}
impl DateRange {
    fn parse(args: &Value) -> Result<Self> {
        let bad = || {
            Error::new(
                "INVALID_DATE_RANGE",
                "Use calendar dates in YYYY-MM-DD format with start_date at or before end_date",
            )
        };
        let day = |key| -> Result<Option<i64>> {
            args[key]
                .as_str()
                .map(|raw| {
                    let date = Date::parse(raw, DATE_FORMAT).map_err(|_| bad())?;
                    Ok(date
                        .midnight()
                        .assume_utc()
                        .unix_timestamp()
                        .div_euclid(DAY))
                })
                .transpose()
        };
        let (first, last) = (day("start_date")?, day("end_date")?);
        if matches!((first,last),(Some(a),Some(b)) if a > b) {
            return Err(bad());
        }
        Ok(Self { first, last })
    }
    fn overlap(&self, start: i64, end: i64) -> Option<(i64, i64)> {
        let start = self.first.map_or(start, |day| start.max(day * DAY));
        let end = self.last.map_or(end, |day| end.min((day + 1) * DAY));
        (start < end).then_some((start, end))
    }
}

fn valid_session(s: &Session) -> bool {
    (946684800..=i64::from(u32::MAX)).contains(&s.start)
        && (10..=604800).contains(&s.secs)
        && (-720..=840).contains(&s.tz)
        && s.from <= 10000
        && s.to <= 10000
}

fn local_start(session: &Session) -> i64 {
    session.start + i64::from(session.tz) * 60
}

fn matches_book(session: &Session, path: Option<&str>) -> bool {
    path.is_none_or(|path| session.path.as_deref().is_some_and(|stored| stored == path))
}

fn readings(
    log: Log<Session>,
    name: &str,
    args: &Value,
    range: &DateRange,
    book: Option<&str>,
) -> Value {
    let observed = log.items.iter().map(|s| local_start(s).div_euclid(DAY));
    let first = observed.clone().min();
    let last = log
        .items
        .iter()
        .map(|s| (local_start(s) + i64::from(s.secs) - 1).div_euclid(DAY))
        .max();
    let mut totals = BTreeMap::<i64, u64>::new();
    let mut rows = Vec::new();
    let mut total_secs = 0u64;
    let mut count = 0;
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    let history = name == "epaper_get_reading_history";
    for session in log.items.iter().rev().filter(|s| matches_book(s, book)) {
        let start = local_start(session);
        let Some((mut cursor, end)) = range.overlap(start, start + i64::from(session.secs)) else {
            continue;
        };
        count += 1;
        if history {
            if count > offset && rows.len() < limit {
                let mut item = json!({"started_at":format_time(session.start),"utc_offset_minutes":session.tz,
                    "active_seconds":session.secs,"local_start_date":date_label(start.div_euclid(DAY)),
                    "from_progress_basis_points":session.from,"to_progress_basis_points":session.to});
                optional(
                    &mut item,
                    "device_path",
                    session
                        .path
                        .as_deref()
                        .filter(|path| files::sd_book(path).is_ok()),
                );
                optional(&mut item, "title", session.title.as_deref());
                rows.push(item);
            }
        } else {
            total_secs += (end - cursor) as u64;
            while cursor < end {
                let day = cursor.div_euclid(DAY);
                let next = end.min((day + 1) * DAY);
                *totals.entry(day).or_default() += (next - cursor) as u64;
                cursor = next;
            }
        }
    }
    let mut result = json!({"source":SESSION_PATH,"schema_version":1,"captured_at":captured_at(),
        "coverage":{"first_local_date":first.map(date_label),"last_local_date":last.map(date_label),"saved_sessions":log.items.len()},
        "invalid_lines":log.invalid_lines,"incomplete_tail":log.incomplete_tail,
        "partial":log.invalid_lines > 0 || log.incomplete_tail,"session_count":count,
        "units":{"active_seconds":"seconds","progress":"basis_points"}});
    optional(&mut result, "device_path", book);
    optional(&mut result, "start_date", range.first.map(date_label));
    optional(&mut result, "end_date", range.last.map(date_label));
    if history {
        result["sessions"] = json!(rows);
        result["next_offset"] = json!((offset + rows.len() < count).then_some(offset + rows.len()));
    } else {
        // The log has a start time and measured active seconds, but no timestamps for pauses.
        result["daily_allocation"] =
            json!("active_seconds_projected_consecutively_from_session_start_in_recorded_timezone");
        result["active_seconds"] = json!(total_secs);
        result["daily"] = json!(
            totals
                .iter()
                .map(|(&day, &seconds)| json!({"date":date_label(day),"active_seconds":seconds}))
                .collect::<Vec<_>>()
        );
    }
    result
}

fn valid_vocabulary(v: &Vocabulary) -> bool {
    v.version == 1
        && v.id.len() == 32
        && v.id.bytes().all(|b| b.is_ascii_hexdigit())
        && !v.word.is_empty()
        && v.word.len() <= 160
        && v.headword.len() <= 160
        && !v.definition.is_empty()
        && v.definition.len() <= 2048
}

fn vocabulary_export(data: &Value, format: &str) -> String {
    if format == "json" {
        return serde_json::to_string_pretty(data).unwrap() + "\n";
    }
    let mut tsv = String::new();
    for item in data["lookups"].as_array().unwrap() {
        let sanitize = |key| text(item, key).replace(['\t', '\r', '\n'], " ");
        tsv.push_str(&format!(
            "{}\t{}\n",
            sanitize("word"),
            sanitize("definition")
        ));
    }
    tsv
}

impl Wifi {
    pub(super) async fn observations(
        &self,
        s: &Status,
        name: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let firmware = self.file_transfer_firmware(s, cancel).await?;
        if firmware == Some(reading::Firmware::CrossInk) && name == "epaper_get_reading_stats" {
            return self.ink_statistics(s, args, cancel).await;
        }
        if firmware != Some(reading::Firmware::StockModern) {
            return Err(Error::new(
                "READING_DATA_UNSUPPORTED",
                "This log requires a supported CrossPoint 2.1 or later 2.x release",
            ));
        }
        let vocabulary = name == "epaper_export_vocabulary";
        let source = if vocabulary {
            VOCABULARY_PATH
        } else {
            SESSION_PATH
        };
        let bytes = self
            .read_record(s, source, MAX_LOG_BYTES, cancel)
            .await?
            .ok_or_else(|| {
                Error::new(
                    "NO_SAVED_DATA",
                    "The reader has no saved log for this request",
                )
            })?;
        let mut data = if vocabulary {
            let log: Log<Vocabulary> = parse_log(&bytes, 24576, valid_vocabulary, cancel)?;
            let filter = args["word"].as_str().map(str::to_lowercase);
            let offset = args["offset"].as_u64().unwrap_or(0) as usize;
            let limit = args["limit"].as_u64().unwrap_or(50) as usize;
            let entries = log.items.iter().rev().filter(|item| {
                filter.as_ref().is_none_or(|word| {
                    item.word.to_lowercase().contains(word)
                        || item.headword.to_lowercase().contains(word)
                })
            });
            let count = entries.clone().count();
            let lookups = entries.skip(offset).take(limit).collect::<Vec<_>>();
            json!({"source":source,"schema_version":1,"captured_at":captured_at(),"total":count,
                "lookups":lookups,"next_offset":(offset+lookups.len()<count).then_some(offset+lookups.len()),
                "partial":log.invalid_lines>0 || log.incomplete_tail,"invalid_lines":log.invalid_lines,
                "incomplete_tail":log.incomplete_tail})
        } else {
            let range = DateRange::parse(args)?;
            let path = args["device_path"].as_str();
            if let Some(path) = path {
                files::sd_book(path)?;
            }
            let log = parse_log(&bytes, 512, valid_session, cancel)?;
            readings(log, name, args, &range, path)
        };
        if s.device_id.is_some() {
            self.identity(s, cancel).await?;
        }
        if let Some(output) = args["output_name"].as_str() {
            let format = args["format"].as_str().unwrap_or("json");
            if files::extension(output) != format {
                return Err(Error::new(
                    "EXPORT_FORMAT",
                    "Use a filename extension that matches the export format",
                ));
            }
            let serialized = if vocabulary {
                vocabulary_export(&data, format)
            } else {
                serde_json::to_string_pretty(&data).unwrap() + "\n"
            };
            data["exported"] = files::export(output, serialized.as_bytes(), cancel)?;
        }
        Ok(completed(Some(s), data))
    }
}
