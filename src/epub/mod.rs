mod publication;
mod raster;

use crate::{
    files::{self, Source},
    model::{Error, Result, check},
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read, Write},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const MIMETYPE: &[u8] = b"application/epub+zip";
const CONTAINER: &str = "META-INF/container.xml";
const ENCRYPTION: &str = "META-INF/encryption.xml";
const MAX_MEMBERS: usize = 20_000;
const MAX_EXPANDED: u64 = 256 * 1024 * 1024;
const MAX_DOCUMENT: u64 = 12 * 1024 * 1024;

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;
type Writer = ZipWriter<Cursor<Vec<u8>>>;

#[derive(Serialize)]
pub(crate) struct Optimization {
    profile: &'static str,
    max_image_width: u32,
    max_image_height: u32,
    jpeg_quality: u8,
    images_converted: usize,
    images_preserved: usize,
    embedded_fonts_removed: usize,
    original_bytes: usize,
    original_sha256: String,
}

struct Member {
    index: usize,
    path: String,
    size: u64,
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    start: Instant,
}

impl Budget<'_> {
    fn check(&self) -> Result<()> {
        check(self.cancel)?;
        if self.start.elapsed() >= Duration::from_secs(120) {
            return Err(Error::new(
                "EPUB_OPTIMIZATION_TIMEOUT",
                "EPUB optimization exceeded two minutes. Use optimize_epub=false to upload the original",
            ));
        }
        Ok(())
    }
}

fn invalid() -> Error {
    Error::new(
        "EPUB_OPTIMIZATION_FAILED",
        "Could not safely optimize this EPUB. Use optimize_epub=false to upload the original",
    )
}

fn too_large() -> Error {
    Error::new(
        "EPUB_OPTIMIZATION_LIMIT",
        "The EPUB exceeds optimization size or entry limits. Use optimize_epub=false to upload the original",
    )
}

pub(crate) async fn optimize(
    source: Source,
    device: &str,
    preserve_fonts: bool,
    cancel: &CancellationToken,
) -> Result<(Source, Optimization)> {
    // The File Transfer page also uses the X4 profile when it cannot identify X3 or X4.
    let profile = if device == "X3" { "X3" } else { "X4" };
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let budget = Budget {
            cancel: &cancel,
            start: Instant::now(),
        };
        let (bytes, report) = convert(&source.bytes, profile, preserve_fonts, &budget)?;
        Ok((
            Source {
                name: source.name,
                bytes,
            },
            report,
        ))
    })
    .await
    .map_err(|_| invalid())?
}

fn inspect(archive: &mut Archive<'_>, budget: &Budget<'_>) -> Result<Vec<Member>> {
    if archive.len() > MAX_MEMBERS {
        return Err(too_large());
    }
    let (mut expanded, mut paths) = (0u64, HashSet::new());
    let mut members = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        budget.check()?;
        let file = archive.by_index_raw(index).map_err(|_| invalid())?;
        if file.is_dir() {
            continue;
        }
        let path = file.name().map_err(|_| invalid())?;
        if path.len() > 4096
            || path.contains(['\\', '\0'])
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !paths.insert(path.to_string())
            || file.is_symlink()
            || file.encrypted()
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(invalid());
        }
        expanded = expanded
            .checked_add(file.size())
            .filter(|&size| size <= MAX_EXPANDED)
            .ok_or_else(too_large)?;
        members.push(Member {
            index,
            path: path.into(),
            size: file.size(),
        });
    }
    Ok(members)
}

fn read_member(
    archive: &mut Archive<'_>,
    member: &Member,
    cap: u64,
    budget: &Budget<'_>,
) -> Result<Vec<u8>> {
    if member.size > cap {
        return Err(too_large());
    }
    let file = archive.by_index(member.index).map_err(|_| invalid())?;
    let mut input = file.take(member.size + 1);
    let mut bytes = Vec::new();
    let mut block = [0; 32 * 1024];
    loop {
        budget.check()?;
        let size = input.read(&mut block).map_err(|_| invalid())?;
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&block[..size]);
    }
    if bytes.len() as u64 != member.size {
        return Err(invalid());
    }
    Ok(bytes)
}

fn write_member(
    writer: &mut Writer,
    name: &str,
    bytes: &[u8],
    method: CompressionMethod,
) -> Result<()> {
    writer
        .start_file(
            name,
            SimpleFileOptions::default().compression_method(method),
        )
        .map_err(|_| invalid())?;
    writer.write_all(bytes).map_err(|_| invalid())
}

fn jpeg_path(path: &str, used: &mut HashSet<String>) -> String {
    let (stem, _) = path.rsplit_once('.').expect("image extension");
    let canonical = format!("{stem}.jpg");
    if canonical == path || used.insert(canonical.to_lowercase()) {
        return canonical;
    }
    for sequence in 1.. {
        let candidate = format!("{stem}-optimized-{sequence}.jpg");
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

fn is_raster(path: &str) -> bool {
    matches!(
        files::extension(path).as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp"
    )
}

fn convert(
    input: &[u8],
    profile: &'static str,
    preserve_fonts: bool,
    budget: &Budget<'_>,
) -> Result<(Vec<u8>, Optimization)> {
    let bounds = if profile == "X3" {
        (528, 792)
    } else {
        (480, 800)
    };
    let mut archive = ZipArchive::new(Cursor::new(input)).map_err(|_| invalid())?;
    let members = inspect(&mut archive, budget)?;
    archive
        .validate_header_consistency()
        .map_err(|_| invalid())?;
    budget.check()?;
    let index: HashMap<&str, &Member> = members
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mimetype = index.get("mimetype").ok_or_else(invalid)?;
    if read_member(&mut archive, mimetype, 64, budget)? != MIMETYPE {
        return Err(invalid());
    }
    if index.contains_key("META-INF/signatures.xml") {
        return Err(Error::new(
            "EPUB_SIGNED",
            "Optimizing a signed EPUB would invalidate its signature. Use optimize_epub=false to upload the signed original",
        ));
    }
    let mut publication =
        publication::Publication::load(&mut archive, &index, preserve_fonts, budget)?;
    let mut reserved = index.keys().map(|name| name.to_lowercase()).collect();
    let mut processed = HashSet::new();
    let (mut converted, mut preserved, mut image_bytes) = (0, 0, 0usize);

    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    write_member(&mut writer, "mimetype", MIMETYPE, CompressionMethod::Stored)?;
    for member in &members {
        budget.check()?;
        if !is_raster(&member.path) || publication.fonts.contains(&member.path) {
            continue;
        }
        if member.size > files::MAX_BYTES as u64 || publication.encrypted.contains(&member.path) {
            preserved += 1;
            continue;
        }
        let bytes = read_member(&mut archive, member, files::MAX_BYTES as u64, budget)?;
        let jpeg = match raster::convert(&bytes, bounds) {
            Ok(jpeg) => jpeg,
            Err(_) => {
                preserved += 1;
                continue;
            }
        };
        image_bytes += jpeg.len();
        if image_bytes > files::MAX_BYTES {
            return Err(too_large());
        }
        let new_path = jpeg_path(&member.path, &mut reserved);
        write_member(&mut writer, &new_path, &jpeg, CompressionMethod::Stored)?;
        processed.insert(member.path.as_str());
        publication.images.insert(member.path.clone(), new_path);
        converted += 1;
    }
    // XHTML changes determine whether an OPF item still needs the SVG property.
    let documents = members
        .iter()
        .filter(|member| publication.is_content(&member.path))
        .collect::<Vec<_>>();
    for member in documents {
        budget.check()?;
        if publication.fonts.contains(&member.path) || publication.encrypted.contains(&member.path)
        {
            continue;
        }
        let bytes = read_member(&mut archive, member, MAX_DOCUMENT, budget)?;
        let (new, flattened) = publication.rewrite_content(&member.path, &bytes)?;
        if flattened {
            publication.flattened.insert(member.path.clone());
        }
        if let Some(new) = new {
            write_member(&mut writer, &member.path, &new, CompressionMethod::Deflated)?;
            processed.insert(member.path.as_str());
        }
    }
    for member in &members {
        budget.check()?;
        if member.path == "mimetype"
            || processed.contains(member.path.as_str())
            || publication.fonts.contains(&member.path)
            || member.path == ENCRYPTION && publication.drop_encryption
        {
            continue;
        }
        if let Some(updated) = publication.rewrite_other(&mut archive, member, budget)? {
            write_member(
                &mut writer,
                &member.path,
                &updated,
                CompressionMethod::Deflated,
            )?;
        } else {
            let file = archive.by_index_raw(member.index).map_err(|_| invalid())?;
            writer.raw_copy_file(file).map_err(|_| invalid())?;
        }
    }
    let output = writer.finish().map_err(|_| invalid())?.into_inner();
    if output.len() > files::MAX_BYTES {
        return Err(too_large());
    }
    budget.check()?;
    Ok((
        output,
        Optimization {
            profile,
            max_image_width: bounds.0,
            max_image_height: bounds.1,
            jpeg_quality: raster::JPEG_QUALITY,
            images_converted: converted,
            images_preserved: preserved,
            embedded_fonts_removed: publication.fonts.len(),
            original_bytes: input.len(),
            original_sha256: files::digest(input),
        },
    ))
}
