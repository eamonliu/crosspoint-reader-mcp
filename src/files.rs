use crate::model::{Error, Result, check, config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

pub const MAX_BYTES: usize = 64 * 1024 * 1024;

pub fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_book(name: &str) -> bool {
    matches!(
        extension(name).as_str(),
        "epub" | "xtc" | "xtch" | "txt" | "md"
    )
}

fn supports(name: &str, category: &str) -> bool {
    let ext = extension(name);
    match category {
        "books" => matches!(ext.as_str(), "epub" | "xtc" | "txt" | "md"),
        "fonts" => matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "cpfont"),
        "dicts" => matches!(ext.as_str(), "ifo" | "idx" | "dict" | "dz" | "syn"),
        "credentials" => ext == "txt",
        "firmware" => ext == "bin",
        "images" => matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp"),
        _ => false,
    }
}

fn component(name: &str, max: usize, relative: bool) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit());
    let alias = stem.rsplit_once('~').is_some_and(|(prefix, n)| {
        !prefix.is_empty()
            && !n.is_empty()
            && n.bytes().all(|x| x.is_ascii_digit())
            && stem.len() <= 8
            && name
                .split_once('.')
                .is_none_or(|(_, ext)| !ext.is_empty() && ext.len() <= 3)
    });
    !name.is_empty()
        && name.len() <= max
        && !name.starts_with([' ', '.'])
        && !name.ends_with([' ', '.'])
        && !name
            .bytes()
            .any(|b| b < 32 || b == 127 || b"/\\:<>\"|?*".contains(&b))
        && !reserved
        && if relative {
            !name.contains('~')
        } else {
            !alias
                && !name.eq_ignore_ascii_case("system volume information")
                && !name.eq_ignore_ascii_case("xtcache")
        }
}

pub fn sd_component(name: &str) -> bool {
    component(name, 255, false)
}

pub fn relative(path: &str, category: Option<&str>) -> Result<()> {
    if path.len() > 192
        || path.split('/').count() > 6
        || !path.split('/').all(|p| component(p, 96, true))
    {
        return Err(Error::new(
            "INVALID_DEVICE_PATH",
            "Use a relative FAT path within the selected category",
        ));
    }
    if let Some(category) = category
        && !supports(path, category)
    {
        return Err(Error::new(
            "UNSUPPORTED_EXTENSION",
            format!("File extension is unsupported for {category}"),
        ));
    }
    Ok(())
}

pub fn sd_path(path: &str) -> Result<()> {
    if path == "/"
        || path.len() <= 1024
            && path
                .strip_prefix('/')
                .is_some_and(|s| s.split('/').all(sd_component))
    {
        return Ok(());
    }
    Err(Error::new(
        "INVALID_DEVICE_PATH",
        "Use an absolute SD path from the library, without hidden or system folders",
    ))
}

pub fn sd_book(path: &str) -> Result<()> {
    sd_path(path)?;
    if !is_book(path) {
        return Err(Error::new(
            "UNSUPPORTED_EXTENSION",
            "Choose an EPUB, XTC, XTCH, TXT or Markdown file",
        ));
    }
    Ok(())
}

pub fn split(path: &str) -> (&str, &str) {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    (if parent.is_empty() { "/" } else { parent }, name)
}
pub fn join(parent: &str, name: &str) -> String {
    format!("{}/{name}", parent.trim_end_matches('/'))
}

fn valid_signature(name: &str, head: &[u8], size: usize) -> bool {
    match extension(name).as_str() {
        "epub" => {
            size >= 172
                && head.len() >= 58
                && head.starts_with(b"PK\x03\x04")
                && head[6] & 1 == 0
                && head[8..10] == [0, 0]
                && head[26..30] == [8, 0, 0, 0]
                && &head[30..58] == b"mimetypeapplication/epub+zip"
        }
        "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => head.starts_with(b"\xff\xd8\xff"),
        "webp" => head.starts_with(b"RIFF"),
        "xtc" => head.starts_with(b"XTC\0") || head.starts_with(b"XTCH"),
        "idx" | "dict" | "syn" => true,
        "dz" => head.starts_with(b"\x1f\x8b\x08"),
        "bin" => head.starts_with(b"\xe9"),
        "cpfont" => head.starts_with(b"CPFONT\0\0"),
        "ttc" => head.starts_with(b"ttcf"),
        "ttf" | "otf" => [b"\0\x01\0\0", b"OTTO", b"true"]
            .iter()
            .any(|s| head.starts_with(*s)),
        _ => head.starts_with(b"\xff\xfe") || head.starts_with(b"\xfe\xff") || !head.contains(&0),
    }
}

pub struct Source {
    pub name: String,
    pub bytes: Vec<u8>,
}
pub fn source(path: &str, category: &str, cancel: &CancellationToken) -> Result<Source> {
    let filename = Path::new(path);
    let roots: Vec<_> = std::env::split_paths(&config("UPLOAD_ROOTS").unwrap_or_default())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    let scope = || {
        Error::new(
            "FILE_SCOPE",
            "Use an absolute file path inside an approved CROSSPIONT_UPLOAD_ROOTS folder",
        )
    };
    let local = |_| Error::new("LOCAL_FILE", "Cannot open the approved source file");
    if roots.is_empty() || !filename.is_absolute() || roots.iter().any(|root| !root.is_absolute()) {
        return Err(scope());
    }
    let roots = roots
        .iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(local)?;
    if roots.iter().any(|r| r.parent().is_none() || !r.is_dir()) {
        return Err(scope());
    }
    let canonical = fs::canonicalize(filename).map_err(local)?;
    if !roots
        .iter()
        .any(|r| canonical.starts_with(r) && canonical != *r)
    {
        return Err(scope());
    }
    let name = canonical
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(scope)?
        .to_owned();
    relative(&name, Some(category))?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(&canonical).map_err(local)?;
    let metadata = file.metadata().map_err(local)?;
    let resolved = fs::canonicalize(filename).map_err(local)?;
    if resolved != canonical || !metadata.is_file() {
        return Err(scope());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let actual = fs::metadata(&resolved).map_err(local)?;
        if (metadata.dev(), metadata.ino()) != (actual.dev(), actual.ino()) {
            return Err(scope());
        }
    }
    let max = match category {
        "images" => 16 * 1024 * 1024,
        "credentials" => 1024,
        _ => MAX_BYTES,
    };
    if !(1..=max as u64).contains(&metadata.len()) {
        return Err(Error::new(
            "FILE_SIZE",
            format!("File size must be 1 to {max} bytes"),
        ));
    }
    let mut bytes = vec![0; metadata.len() as usize];
    for chunk in bytes.chunks_mut(65536) {
        check(cancel)?;
        file.read_exact(chunk)
            .map_err(|_| Error::new("FILE_CHANGED", "The source size changed during inspection"))?;
    }
    if !valid_signature(&name, &bytes[..bytes.len().min(512)], bytes.len()) {
        return Err(Error::new(
            "FILE_CONTENT",
            "The source signature does not match the supported file type",
        ));
    }
    Ok(Source { name, bytes })
}

pub fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn export(name: &str, bytes: &[u8], cancel: &CancellationToken) -> Result {
    let scope = || {
        Error::new(
            "EXPORT_SCOPE",
            "Configure an absolute CROSSPIONT_EXPORT_ROOT directory and use a single filename",
        )
    };
    let failed = |_| Error::new("EXPORT_FAILED", "Could not complete the file export");
    let root = PathBuf::from(config("EXPORT_ROOT").ok_or_else(scope)?);
    if !root.is_absolute() || name.contains('/') {
        return Err(scope());
    }
    relative(name, None)?;
    let root = root.canonicalize().map_err(|_| scope())?;
    if root.parent().is_none() || !root.is_dir() {
        return Err(scope());
    }
    if bytes.len() > MAX_BYTES {
        return Err(Error::new("FILE_SIZE", "The download exceeds 64 MiB"));
    }
    let path = root.join(name);
    let mut file = NamedTempFile::new_in(root).map_err(failed)?;
    for chunk in bytes.chunks(65536) {
        check(cancel)?;
        file.write_all(chunk).map_err(failed)?;
    }
    check(cancel)?;
    file.persist_noclobber(&path).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::new("EXPORT_EXISTS", "The export filename already exists")
        } else {
            failed(err.error)
        }
    })?;
    Ok(json!({"local_path":path,"bytes":bytes.len(),"sha256":digest(bytes)}))
}

pub struct HostState(PathBuf);
impl HostState {
    pub fn new() -> Self {
        Self(config("STATE_DIR").map(PathBuf::from).unwrap_or_else(|| {
            PathBuf::from(
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .unwrap_or_default(),
            )
            .join(".crosspoint-reader-mcp")
        }))
    }
    fn root(&self) -> Result<&Path> {
        if !self.0.is_absolute() {
            return Err(Error::new(
                "STATE_SCOPE",
                "Use an absolute CROSSPIONT_STATE_DIR",
            ));
        }
        Ok(&self.0)
    }
    fn ensure_dir(&self) -> Result<&Path> {
        let root = self.root()?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root).map_err(|_| {
            Error::new(
                "STATE_WRITE",
                "Could not create the local reader state directory",
            )
        })?;
        Ok(root)
    }

    pub fn lock_settings(&self, device_id: &str) -> Result<File> {
        let root = self.ensure_dir()?;
        let error = || Error::new("STATE_WRITE", "Could not open the reader settings lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options
            .open(root.join(format!("settings-{device_id}.lock")))
            .map_err(|_| error())?;
        if !file.metadata().map_err(|_| error())?.is_file() {
            return Err(error());
        }
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(Error::new(
                "SETTINGS_BUSY",
                "Another local MCP server is writing settings for this reader",
            )),
            Err(TryLockError::Error(_)) => Err(error()),
        }
    }

    pub fn read(&self, key: &str) -> Result<Option<Value>> {
        let error = || Error::new("STATE_INVALID", "Could not read the local reader state");
        match File::open(self.root()?.join(format!("{key}.json"))) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| error())?;
                if bytes.len() > 1024 * 1024 {
                    return Err(error());
                }
                serde_json::from_slice(&bytes)
                    .map(Some)
                    .map_err(|_| error())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(error()),
        }
    }
    pub fn save(&self, key: &str, value: &Value) -> Result<()> {
        let root = self.ensure_dir()?;
        let error = |_| Error::new("STATE_WRITE", "Could not save the local reader state");
        let mut file = NamedTempFile::new_in(root).map_err(error)?;
        writeln!(
            file,
            "{}",
            serde_json::to_string_pretty(value).expect("JSON value")
        )
        .map_err(error)?;
        file.persist(root.join(format!("{key}.json")))
            .map_err(|err| error(err.error))?;
        Ok(())
    }
    pub fn profiles(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(self.root()?) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => {
                return Err(Error::new(
                    "STATE_INVALID",
                    "Could not list local reading profiles",
                ));
            }
        };
        let mut names: Vec<_> = entries
            .filter_map(|x| x.ok()?.file_name().into_string().ok())
            .filter_map(|x| {
                x.strip_prefix("profile-")?
                    .strip_suffix(".json")
                    .map(str::to_owned)
            })
            .filter(|x| profile_name(x))
            .collect();
        names.sort();
        Ok(names)
    }
}

pub fn profile_name(name: &str) -> bool {
    use std::sync::LazyLock;
    static PATTERN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^[\p{L}\p{N}][\p{L}\p{N} _-]{0,63}$").unwrap());
    PATTERN.is_match(name)
}

pub fn read_export(name: &str, max: usize, cancel: &CancellationToken) -> Result<Vec<u8>> {
    let error = || {
        Error::new(
            "EXPORT_BACKUP_UNAVAILABLE",
            "The verified settings backup could not be read from the export directory",
        )
    };
    if name.contains('/') {
        return Err(error());
    }
    relative(name, None)?;
    let configured = config("EXPORT_ROOT")
        .filter(|p| Path::new(p).is_absolute())
        .ok_or_else(error)?;
    let root = fs::canonicalize(configured).map_err(|_| error())?;
    if root.parent().is_none() || !root.is_dir() {
        return Err(error());
    }
    let path = root.join(name);
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    check(cancel)?;
    if !fs::symlink_metadata(&path).map_err(|_| error())?.is_file() {
        return Err(error());
    }
    let file = options.open(path).map_err(|_| error())?;
    if !file.metadata().map_err(|_| error())?.is_file() {
        return Err(error());
    }
    let mut bytes = Vec::new();
    file.take((max + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| error())?;
    if bytes.len() > max {
        return Err(error());
    }
    check(cancel)?;
    Ok(bytes)
}
