use super::*;
use std::{collections::VecDeque, time::Instant};

const CURSOR_TTL: Duration = Duration::from_secs(600);
const PLAN_TTL: Duration = Duration::from_secs(300);
const WARNING: &str = "Firmware can clear reading progress or detach bookmarks when a book is moved or renamed. Deleting a book can also remove its saved reading data.";

#[derive(Clone)]
pub(super) struct Scan {
    key: String,
    folders: Vec<String>,
    queued: VecDeque<Value>,
    expires: Instant,
}

#[derive(Clone)]
pub(super) struct Plan {
    action: String,
    device_id: String,
    source: Option<String>,
    destination: Option<String>,
    fingerprint: Option<(usize, String)>,
    expires: Instant,
}

impl Plan {
    fn details(&self) -> Value {
        let mut data = json!({"action":self.action});
        optional(&mut data, "source", self.source.as_deref());
        optional(&mut data, "destination", self.destination.as_deref());
        if self.source.is_some() {
            data["reading_data_warning"] = json!(WARNING);
        }
        data
    }
}

impl Wifi {
    pub(super) async fn list(
        &mut self,
        s: &Status,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let subpath = args["subpath"].as_str();
        let scope = args["scope"].as_str().unwrap_or(if subpath.is_some() {
            "books_folder"
        } else {
            "sd"
        });
        let limit = args["limit"].as_u64().map(|x| x as usize);
        let cursor = args["cursor"].as_str();
        if scope == "books_folder" {
            let path = if let Some(subpath) = subpath {
                files::relative(subpath, None)?;
                files::join("/books", subpath)
            } else {
                "/books".into()
            };
            let items = self.directory(s, &path, cancel).await?;
            let version =
                files::digest(&serde_json::to_vec(&json!([s.device_id, path, items])).unwrap());
            let mut offset = 0;
            if let Some(cursor) = cursor {
                offset = cursor
                    .split_once('.')
                    .filter(|(key, _)| *key == version)
                    .and_then(|(_, n)| n.parse::<usize>().ok())
                    .filter(|n| *n > 0 && *n < items.len())
                    .ok_or_else(invalid_cursor)?;
            }
            let end = offset + limit.unwrap_or(if cursor.is_some() { 128 } else { items.len() });
            let entries: Vec<_> = items.iter().skip(offset).take(end-offset).map(|item| {
                let rel_path = subpath.map_or_else(||item.name.clone(),|subpath|format!("{subpath}/{}",item.name));
                json!({"name":item.name,"rel_path":rel_path,"directory":item.is_directory,"size":item.size})
            }).collect();
            let next_cursor = (end < items.len()).then(|| format!("{version}.{end}"));
            return Ok(completed(
                Some(s),
                json!({"entries":entries,"next_cursor":next_cursor}),
            ));
        }
        let root = subpath.unwrap_or("/");
        files::sd_path(root)?;
        self.folder(s, root, cancel).await?;
        self.scans.retain(|_, scan| scan.expires > Instant::now());
        let key = json!([s.device_id.as_deref().unwrap_or(&s.origin), root]).to_string();
        let mut scan = match cursor.filter(|x| !x.is_empty()) {
            Some(cursor) => self
                .scans
                .get(cursor)
                .filter(|scan| scan.key == key)
                .cloned()
                .ok_or_else(invalid_cursor)?,
            None => Scan {
                key,
                folders: vec![root.into()],
                queued: VecDeque::new(),
                expires: Instant::now(),
            },
        };
        let mut entries = Vec::new();
        let mut skipped = Vec::new();
        let started = Instant::now();
        let mut read = 0;
        while entries.len() < limit.unwrap_or(100) {
            if let Some(item) = scan.queued.pop_front() {
                entries.push(item);
                continue;
            }
            if read == 20 || started.elapsed() >= Duration::from_secs(6) {
                break;
            }
            let Some(folder) = scan.folders.pop() else {
                break;
            };
            read += 1;
            let items = match self.directory(s, &folder, cancel).await {
                Ok(items) => items,
                Err(error) if error.code == "DIRECTORY_INACCESSIBLE" && folder != root => {
                    skipped.push(folder);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let mut seen = HashSet::new();
            for item in items {
                if !files::sd_component(&item.name) || !seen.insert(item.name.to_lowercase()) {
                    continue;
                }
                let path = files::join(&folder, &item.name);
                if path.len() > 1024 {
                    if item.is_directory {
                        skipped.push(path);
                    }
                } else if item.is_directory {
                    scan.folders.push(path);
                } else if files::is_book(&item.name) {
                    scan.queued.push_back(json!({"name":item.name,"device_path":path,"directory":false,"size":item.size}));
                }
            }
        }
        if s.device_id.is_some() {
            self.identity(s, cancel).await?;
        }
        if let Some(cursor) = cursor {
            self.scans.remove(cursor);
        }
        let next_cursor = if scan.folders.is_empty() && scan.queued.is_empty() {
            None
        } else {
            if self.scans.len() >= 8
                && let Some((old, _)) = self.scans.iter().min_by_key(|(_, s)| s.expires)
            {
                let old = old.clone();
                self.scans.remove(&old);
            }
            let cursor = Uuid::new_v4().to_string();
            scan.expires = Instant::now() + CURSOR_TTL;
            self.scans.insert(cursor.clone(), scan);
            Some(cursor)
        };
        Ok(completed(
            Some(s),
            json!({"scope":scope,"entries":entries,"next_cursor":next_cursor,"skipped_directories":skipped}),
        ))
    }

    async fn available_destination(
        &self,
        s: &Status,
        path: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if let Some(path) = path {
            self.folder(s, files::split(path).0, cancel).await?;
            if self.entry(s, path, cancel).await?.is_some() {
                return Err(target_exists());
            }
        }
        Ok(())
    }

    pub(super) async fn preview_plan(
        &mut self,
        s: &Status,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result {
        let action = text(args, "action");
        let (source, dest, name) = (
            args["device_path"].as_str(),
            args["destination"].as_str(),
            args["new_name"].as_str(),
        );
        let valid = matches!(
            (action, source, dest, name),
            ("mkdir", None, Some(_), None)
                | ("move", Some(_), Some(_), None)
                | ("rename", Some(_), None, Some(_))
                | ("delete", Some(_), None, None)
        );
        if !valid {
            return Err(Error::new(
                "INVALID_LIBRARY_ACTION",
                "Use mkdir with destination, move with device_path and destination folder, rename with device_path and new_name, or delete with device_path",
            ));
        }
        let mut plan = Plan {
            action: action.into(),
            device_id: s.device_id.clone().ok_or_else(missing_id)?,
            source: None,
            destination: None,
            fingerprint: None,
            expires: Instant::now(),
        };
        if let Some(path) = source {
            files::sd_book(path)?;
            let entry = self
                .entry(s, path, cancel)
                .await?
                .filter(|e| !e.is_directory)
                .ok_or_else(|| Error::new("FILE_NOT_FOUND", "The source book does not exist"))?;
            let parent = files::split(path).0;
            let path = files::join(parent, &entry.name);
            files::sd_book(&path)?;
            if let Some(dest) = dest {
                files::sd_path(dest)?;
                let full = files::join(dest, &entry.name);
                files::sd_path(&full)?;
                plan.destination = Some(full);
            }
            if let Some(name) = name {
                if !files::sd_component(name) {
                    return Err(Error::new(
                        "INVALID_DEVICE_PATH",
                        "Supply a filename for the rename",
                    ));
                }
                if files::extension(name) != files::extension(&entry.name) {
                    return Err(Error::new(
                        "UNSUPPORTED_EXTENSION",
                        "Keep the original book format when renaming",
                    ));
                }
                let full = files::join(parent, name);
                files::sd_book(&full)?;
                plan.destination = Some(full);
            }
            plan.fingerprint = Some((
                entry.size,
                self.hash_remote(s, &path, entry.size, cancel).await?,
            ));
            plan.source = Some(path);
        } else if let Some(path) = dest {
            files::sd_path(path)?;
            if path == "/" {
                return Err(target_exists());
            }
            plan.destination = Some(path.into());
        }
        self.available_destination(s, plan.destination.as_deref(), cancel)
            .await?;
        self.identity(s, cancel).await?;
        let now = Instant::now();
        self.plans.retain(|_, plan| plan.expires > now);
        if self.plans.len() >= 16
            && let Some((old, _)) = self.plans.iter().min_by_key(|(_, plan)| plan.expires)
        {
            let old = old.clone();
            self.plans.remove(&old);
        }
        let id = Uuid::new_v4().to_string();
        plan.expires = now + PLAN_TTL;
        let expiration = (time::OffsetDateTime::now_utc() + PLAN_TTL)
            .format(&time::macros::format_description!(
                "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
            ))
            .expect("valid UTC timestamp");
        let mut data = plan.details();
        data["plan_id"] = json!(id);
        data["requires_confirmation"] = json!(true);
        data["expires_at"] = json!(expiration);
        self.plans.insert(id, plan);
        Ok(completed(Some(s), data))
    }

    pub(super) async fn apply_plan(&mut self, args: &Value, ctx: &Context) -> Result {
        let cancel = &ctx.cancel;
        let id = text(args, "plan_id");
        let expired = || Error::new("PLAN_EXPIRED", "Preview the operation again");
        self.plans.retain(|_, plan| plan.expires > Instant::now());
        let plan = self.plans.get(id).cloned().ok_or_else(expired)?;
        if !flag(args, "confirmed", false) {
            return Err(Error::new(
                "CONFIRMATION_REQUIRED",
                "Ask the user to confirm the exact operation and any reading-data warning first",
            ));
        }
        if ctx.form {
            let paths = [plan.source.as_deref(), plan.destination.as_deref()]
                .into_iter()
                .flatten()
                .map(|path| json!(path).to_string())
                .collect::<Vec<_>>()
                .join(" → ");
            let warning = if plan.source.is_some() {
                format!(" {WARNING}")
            } else {
                String::new()
            };
            let message = format!(
                "Confirm {} on reader {}: {paths}.{warning}",
                plan.action, plan.device_id
            );
            if !ctx.confirm(message, "confirm", "Confirm").await? {
                return Ok(
                    json!({"state":"cancelled","code":"DECLINED","message":"The library operation was declined","device_id":plan.device_id}),
                );
            }
        }
        let s = self.connect(cancel).await?;
        if s.device_id.as_deref() != Some(plan.device_id.as_str()) {
            return Err(Error::new(
                "DEVICE_CHANGED",
                "The preview belongs to a different reader",
            ));
        }
        self.available_destination(&s, plan.destination.as_deref(), cancel)
            .await?;
        if let (Some(path), Some((size, digest))) = (&plan.source, &plan.fingerprint) {
            let unchanged = self
                .entry(&s, path, cancel)
                .await?
                .is_some_and(|e| !e.is_directory && e.size == *size)
                && self.hash_remote(&s, path, *size, cancel).await? == *digest;
            if !unchanged {
                return Err(Error::new(
                    "PLAN_CONFLICT",
                    "The source changed since the preview. Create a new preview",
                ));
            }
        }
        self.identity(&s, cancel).await?;
        check(cancel)?;
        if plan.expires <= Instant::now() || self.plans.remove(id).is_none() {
            return Err(expired());
        }
        let source = plan.source.as_deref().unwrap_or("");
        let dest = plan.destination.as_deref().unwrap_or("");
        let (parent, name) = files::split(dest);
        let form = match plan.action.as_str() {
            "mkdir" => vec![("path", parent), ("name", name)],
            "move" => vec![("path", source), ("dest", parent)],
            "rename" => vec![("path", source), ("name", name)],
            _ => vec![("path", source)],
        };
        let _ = send(
            self.client
                .post(format!("{}/{}", s.origin, plan.action))
                .form(&form),
            cancel,
        )
        .await;
        let verified: Result<bool> = async {
            self.identity(&s, cancel).await?;
            let source_exists = if source.is_empty() {
                false
            } else {
                self.entry(&s, source, cancel).await?.is_some()
            };
            let destination = if dest.is_empty() {
                None
            } else {
                self.entry(&s, dest, cancel).await?
            };
            let matches = match (plan.action.as_str(), destination, plan.fingerprint.as_ref()) {
                ("mkdir", Some(entry), _) => entry.is_directory,
                ("delete", _, _) => !source_exists,
                (_, Some(entry), Some((size, digest)))
                    if !source_exists && !entry.is_directory && entry.size == *size =>
                {
                    self.hash_remote(&s, dest, *size, cancel).await? == *digest
                }
                _ => false,
            };
            self.identity(&s, cancel).await?;
            Ok(matches)
        }
        .await;
        let mut data = plan.details();
        if matches!(verified, Ok(true)) {
            data["verified"] = json!(true);
            Ok(completed(Some(&s), data))
        } else {
            Ok(Error::unknown("LIBRARY_UNVERIFIED","The SD change could not be verified. List the source and destination before planning another operation.")
                .annotate(completed(Some(&s),data)))
        }
    }
}

fn invalid_cursor() -> Error {
    Error::new(
        "INVALID_CURSOR",
        "Start a new library listing for this reader and folder",
    )
}
