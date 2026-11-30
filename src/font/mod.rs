mod layout;

use crate::{
    files,
    model::{Error, Result, check, text},
};
use freetype::{Face, Library, bitmap::PixelMode, face::LoadFlag};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const MAX_INPUT: usize = 32 * 1024 * 1024;
const MAGIC: &[u8] = b"CPFONT\0\0";
const HEADER: usize = 32;
const STYLE_ENTRY: usize = 32;

pub struct Output {
    pub name: String,
    pub data: Vec<u8>,
    pub points: u8,
}
type Range = (u32, u32);

struct Budget {
    cancel: CancellationToken,
    start: Instant,
}
impl Budget {
    fn check(&self) -> Result<()> {
        check(&self.cancel)?;
        if self.start.elapsed() >= Duration::from_secs(120) {
            return Err(Error::new(
                "FONT_BUILD_TIMEOUT",
                "Font conversion timed out",
            ));
        }
        Ok(())
    }
}

fn bad_font() -> Error {
    Error::new(
        "FONT_BUILD_FAILED",
        "CrossPoint Font Builder could not convert the supplied fonts",
    )
}
fn format_error() -> Error {
    Error::new(
        "FONT_FORMAT",
        "Expected a supported size-specific .cpfont v4 file with a regular style",
    )
}
fn output_too_large() -> Error {
    Error::new(
        "FONT_BUILD_SIZE",
        "The font build exceeds the 64 MiB output limit",
    )
}

fn existing_points(name: &str, data: &[u8]) -> Result<u8> {
    let base = name.rsplit_once('.').map(|(s, _)| s).unwrap_or("");
    let points = base
        .rsplit_once('_')
        .and_then(|(_, s)| s.parse::<u8>().ok())
        .filter(|&v| v > 0)
        .ok_or_else(format_error)?;
    if data.len() < 64
        || !data.starts_with(MAGIC)
        || data[8..10] != [4, 0]
        || !(1..=4).contains(&data[12])
        || HEADER + usize::from(data[12]) * STYLE_ENTRY > data.len()
        || data[32] != 0
        || data[40..44] == [0; 4]
    {
        return Err(format_error());
    }
    Ok(points)
}

fn coverage(args: &Value) -> Result<Vec<Range>> {
    static PRESETS: LazyLock<BTreeMap<String, Vec<Range>>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("coverage.json"))
            .expect("built-in Unicode coverage presets")
    });
    static HEX: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\(?\s*0x([0-9a-f]+)\s*(?:-\s*0x([0-9a-f]+)\s*)?\)?$").unwrap()
    });
    let mut ranges = PRESETS["base"].clone();
    ranges.push((0xfffd, 0xfffd));
    let tokens = args
        .as_array()
        .map(|v| v.iter().filter_map(Value::as_str).collect::<Vec<_>>())
        .unwrap_or_else(|| vec!["reading"]);
    for token in tokens
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        if let Some(r) = PRESETS.get(&token) {
            ranges.extend(r);
            continue;
        }
        let custom = HEX
            .captures(&token)
            .and_then(|caps| {
                let start = u32::from_str_radix(&caps[1], 16).ok()?;
                let end = if let Some(end) = caps.get(2) {
                    u32::from_str_radix(end.as_str(), 16).ok()?
                } else {
                    start
                };
                (start <= end && end <= 0x10ffff).then_some((start, end))
            })
            .ok_or_else(|| {
                Error::new(
                    "FONT_COVERAGE",
                    "Use a CrossPoint Unicode preset or a hexadecimal range",
                )
            })?;
        ranges.push(custom);
    }
    ranges.sort_unstable();
    let mut merged: Vec<Range> = Vec::new();
    for (start, end) in ranges {
        if let Some((_, last)) = merged.last_mut()
            && start <= *last + 1
        {
            *last = (*last).max(end);
        } else {
            merged.push((start, end));
        }
    }
    if merged.iter().map(|(a, b)| b - a + 1).sum::<u32>() > 65536 {
        return Err(Error::new(
            "FONT_COVERAGE",
            "Select up to 65,536 Unicode code points per font build",
        ));
    }
    Ok(merged)
}

pub async fn prepare(args: &Value, cancel: &CancellationToken) -> Result<Vec<Output>> {
    let (args, cancel) = (args.clone(), cancel.clone());
    tokio::task::spawn_blocking(move || build(&args, &cancel))
        .await
        .map_err(|_| bad_font())?
}

pub async fn export(args: &Value, cancel: &CancellationToken) -> Result {
    let fonts = prepare(args, cancel).await?;
    let family = text(args, "font_family_name");
    let mut written = Vec::new();
    for font in fonts {
        match files::export(&font.name, &font.data, cancel) {
            Ok(mut receipt) => {
                receipt["size_pt"] = json!(font.points);
                written.push(receipt);
            }
            Err(e) if written.is_empty() => return Err(e),
            Err(e) => {
                return Ok(
                    json!({"state":"failed","code":"FONT_EXPORT_PARTIAL","message":e.message,
                "data":{"family":family,"files":written}}),
                );
            }
        }
    }
    Ok(
        json!({"state":"completed","code":0,"message":"Font files exported","data":{"family":family,"files":written}}),
    )
}

fn build(args: &Value, cancel: &CancellationToken) -> Result<Vec<Output>> {
    let first = files::source(text(args, "local_path"), "fonts", cancel)?;
    if first.bytes.len() > MAX_INPUT {
        return Err(Error::new("FILE_SIZE", "Font inputs are limited to 32 MiB"));
    }
    let family = text(args, "font_family_name");
    let extension = files::extension(&first.name);
    let extra = ["bold_path", "italic_path", "bolditalic_path"];
    if extension == "cpfont" {
        if ["sizes", "coverage"]
            .into_iter()
            .chain(extra)
            .any(|key| args.get(key).is_some())
        {
            return Err(Error::new(
                "FONT_OPTIONS",
                "Sizes, coverage and extra styles are available when converting TTF or OTF sources",
            ));
        }
        let points = existing_points(&first.name, &first.bytes)?;
        return Ok(vec![Output {
            name: format!("{family}_{points}.cpfont"),
            data: first.bytes,
            points,
        }]);
    }
    let supported = |ext: &str| matches!(ext, "ttf" | "otf");
    if !supported(&extension) {
        return Err(Error::new(
            "FONT_FORMAT",
            "Use an individual TTF or OTF font, or a size-specific .cpfont v4 file",
        ));
    }
    let mut total = first.bytes.len();
    let mut sources = vec![(0, first.bytes)];
    for (i, key) in extra.iter().enumerate() {
        if let Some(path) = args[*key].as_str() {
            let source = files::source(path, "fonts", cancel)?;
            if !supported(&files::extension(&source.name)) {
                return Err(Error::new(
                    "FONT_FORMAT",
                    "Each style source must be a TTF or OTF font",
                ));
            }
            total += source.bytes.len();
            if total > MAX_INPUT {
                return Err(Error::new(
                    "FILE_SIZE",
                    "Combined font inputs are limited to 32 MiB",
                ));
            }
            sources.push((i as u8 + 1, source.bytes));
        }
    }
    let ranges = coverage(&args["coverage"])?;
    let sizes: BTreeSet<u8> = args["sizes"]
        .as_array()
        .map(|values| values.iter().map(|v| v.as_u64().unwrap() as u8).collect())
        .unwrap_or_else(|| BTreeSet::from([12, 14, 16, 18]));
    let lib = Library::init().map_err(|_| bad_font())?;
    let budget = Budget {
        cancel: cancel.clone(),
        start: Instant::now(),
    };
    let mut styles = Vec::new();
    for (id, source) in &sources {
        let face = lib
            .new_memory_face2(source.as_slice(), 0)
            .map_err(|_| bad_font())?;
        let parser = ttf_parser::Face::parse(source, 0).map_err(|_| bad_font())?;
        let cmap = ranges
            .iter()
            .flat_map(|&(a, b)| a..=b)
            .filter_map(|cp| {
                let index = face.get_char_index(cp as usize)?;
                Some((cp, ttf_parser::GlyphId(u16::try_from(index).ok()?)))
            })
            .collect::<Vec<_>>();
        let opentype = layout::extract(&parser, &face, &cmap, &budget)?;
        styles.push((*id, face, cmap, opentype));
    }

    let mut output = Vec::new();
    let mut output_bytes = 0;
    for points in sizes {
        budget.check()?;
        let data_offset = HEADER + styles.len() * STYLE_ENTRY;
        let mut data = vec![0; data_offset];
        data[..8].copy_from_slice(MAGIC);
        data[8..10].copy_from_slice(&4u16.to_le_bytes());
        data[10..12].copy_from_slice(&1u16.to_le_bytes());
        data[12] = styles.len() as u8;
        for (i, (id, face, cmap, opentype)) in styles.iter().enumerate() {
            budget.check()?;
            let size = isize::from(points) * 64;
            face.set_char_size(size, size, 150, 150)
                .map_err(|_| bad_font())?;
            let metrics = face.size_metrics().ok_or_else(bad_font)?;
            let advance = u8::try_from((metrics.height + 63) >> 6).map_err(|_| bad_font())?;
            let ascender = i16::try_from((metrics.ascender + 63) >> 6).map_err(|_| bad_font())?;
            let descender = i16::try_from(metrics.descender >> 6).map_err(|_| bad_font())?;
            let kern = opentype.kerning(points);
            let offset = data.len();
            let intervals = intervals(cmap);
            for &(start, end, index) in &intervals {
                for v in [start, end, index] {
                    data.extend(v.to_le_bytes());
                }
            }
            let mut bitmap = Vec::new();
            for &(_, glyph) in cmap {
                budget.check()?;
                pack_glyph(face, glyph, &mut data, &mut bitmap)?;
                if output_bytes + data.len() + bitmap.len() > files::MAX_BYTES {
                    return Err(output_too_large());
                }
            }
            let base = HEADER + i * STYLE_ENTRY;
            let toc = &mut data[base..base + STYLE_ENTRY];
            toc[0] = *id;
            toc[4..8].copy_from_slice(&(intervals.len() as u32).to_le_bytes());
            toc[8..12].copy_from_slice(&(cmap.len() as u32).to_le_bytes());
            toc[12] = advance;
            toc[13..15].copy_from_slice(&ascender.to_le_bytes());
            toc[15..17].copy_from_slice(&descender.to_le_bytes());
            toc[17..19].copy_from_slice(&(kern.left.len() as u16).to_le_bytes());
            toc[19..21].copy_from_slice(&(kern.right.len() as u16).to_le_bytes());
            toc[21] = kern.left_classes;
            toc[22] = kern.right_classes;
            toc[23] = opentype.ligatures.len() as u8;
            toc[24..28].copy_from_slice(&(offset as u32).to_le_bytes());
            for (cp, class) in kern.left.into_iter().chain(kern.right) {
                data.extend(cp.to_le_bytes());
                data.push(class);
            }
            data.extend(kern.matrix.into_iter().map(|v| v as u8));
            for &(pair, out) in &opentype.ligatures {
                data.extend(pair.to_le_bytes());
                data.extend(out.to_le_bytes());
            }
            data.extend(bitmap);
        }
        let name = format!("{family}_{points}.cpfont");
        existing_points(&name, &data)?;
        output_bytes += data.len();
        if output_bytes > files::MAX_BYTES {
            return Err(output_too_large());
        }
        output.push(Output { name, data, points });
    }
    Ok(output)
}

fn intervals(cmap: &[(u32, ttf_parser::GlyphId)]) -> Vec<(u32, u32, u32)> {
    let mut result = Vec::<(u32, u32, u32)>::new();
    for (index, &(cp, _)) in cmap.iter().enumerate() {
        if let Some((_, last, _)) = result.last_mut()
            && cp == *last + 1
        {
            *last = cp;
        } else {
            result.push((cp, cp, index as u32));
        }
    }
    result
}

fn pack_glyph(
    face: &Face<&[u8]>,
    id: ttf_parser::GlyphId,
    records: &mut Vec<u8>,
    bitmaps: &mut Vec<u8>,
) -> Result<()> {
    face.load_glyph(u32::from(id.0), LoadFlag::RENDER | LoadFlag::NO_BITMAP)
        .map_err(|_| bad_font())?;
    let glyph = face.glyph();
    let bitmap = glyph.bitmap();
    let (w, h) = (bitmap.width(), bitmap.rows());
    let advance = (glyph.linear_hori_advance() + (1 << 11)) >> 12;
    let offset = bitmaps.len();
    let mut glyph_record = [0; 16];
    glyph_record[2..4].copy_from_slice(&(advance.clamp(0, 65535) as u16).to_le_bytes());
    glyph_record[12..16].copy_from_slice(&(offset as u32).to_le_bytes());
    if (0..=255).contains(&w) && (0..=255).contains(&h) && (0..=65535).contains(&advance) {
        let (w, h) = (w as usize, h as usize);
        let len = (w * h).div_ceil(4);
        glyph_record[0] = w as u8;
        glyph_record[1] = h as u8;
        glyph_record[4..6].copy_from_slice(&(glyph.bitmap_left() as i16).to_le_bytes());
        glyph_record[6..8].copy_from_slice(&(glyph.bitmap_top() as i16).to_le_bytes());
        glyph_record[8..10].copy_from_slice(&(len as u16).to_le_bytes());
        if len > 0 {
            if bitmap.pixel_mode().ok() != Some(PixelMode::Gray) {
                return Err(bad_font());
            }
            let pitch = bitmap.pitch().unsigned_abs() as usize;
            let src = bitmap.buffer();
            if pitch < w || src.len() < pitch * h {
                return Err(bad_font());
            }
            bitmaps.resize(offset + len, 0);
            for y in 0..h {
                let source_row = if bitmap.pitch() < 0 { h - 1 - y } else { y };
                for x in 0..w {
                    let index = y * w + x;
                    bitmaps[offset + index / 4] |=
                        (src[source_row * pitch + x] >> 6) << (6 - 2 * (index % 4));
                }
            }
        }
    }
    records.extend(glyph_record);
    Ok(())
}
