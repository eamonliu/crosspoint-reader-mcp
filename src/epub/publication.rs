use super::{Archive, Budget, CONTAINER, ENCRYPTION, MAX_DOCUMENT, Member, invalid, read_member};
use crate::{files, model::Result};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::LazyLock,
};

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
const XLINK: &str = "http://www.w3.org/1999/xlink";
const STYLE_ID: &str = "crosspoint-epub-image-layout";
const IMAGE_STYLE: &str = "img,svg{max-width:100%;height:auto}body{overflow-wrap:break-word}table{max-width:100%;table-layout:fixed}pre,code{white-space:pre-wrap}*{box-sizing:border-box}";
const URL_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

type Edit = (Range<usize>, String);

#[derive(Default)]
pub(super) struct Publication {
    pub(super) fonts: HashSet<String>,
    pub(super) encrypted: HashSet<String>,
    pub(super) images: HashMap<String, String>,
    pub(super) flattened: HashSet<String>,
    pub(super) drop_encryption: bool,
    preserve_fonts: bool,
    packages: HashSet<String>,
    html: HashSet<String>,
    ncx_ids: HashMap<String, String>,
    encryption: Option<Vec<u8>>,
}

fn parse(text: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: true,
            nodes_limit: 400_000,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| invalid())
}

fn decode(bytes: &[u8]) -> Result<Cow<'_, str>> {
    if let Some((encoding, length)) = Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling_and_without_replacement(&bytes[length..])
            .ok_or_else(invalid);
    }
    static CHARSET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)(?:^<\?xml\b[^?]*?\bencoding\s*=\s*|<meta\b[^>]*?\bcharset\s*=\s*|^@charset\s+)"#,
            r#"["']?([a-z0-9_-]+)"#
        )).unwrap()
    });
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let encoding = if bytes.starts_with(b"\0<\0") {
        UTF_16BE
    } else if bytes.starts_with(b"<\0") {
        UTF_16LE
    } else {
        CHARSET
            .captures(&prefix)
            .and_then(|m| Encoding::for_label(m[1].as_bytes()))
            .unwrap_or(UTF_8)
    };
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .ok_or_else(invalid)
}

fn write_utf8(value: String) -> Vec<u8> {
    static ENCODING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)(\bencoding\s*=\s*["'])[a-z0-9_-]+(["'])"#).unwrap());
    static CHARSET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)(\bcharset\s*=\s*["']?)[a-z0-9_-]+"#).unwrap());
    let mut output = value;
    // Only declarations in the document prolog or a meta tag are encoding hints.
    if output.starts_with("<?xml")
        && let Some(end) = output.find("?>")
    {
        let xml_decl = ENCODING
            .replace(&output[..end], "${1}UTF-8${2}")
            .into_owned();
        output.replace_range(..end, &xml_decl);
    }
    static CSS_CHARSET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)^(@charset\s+["'])[a-z0-9_-]+(["'])"#).unwrap());
    output = CSS_CHARSET.replace(&output, "${1}UTF-8${2}").into_owned();
    static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<meta\b[^>]*>").unwrap());
    META.replace_all(&output, |cap: &regex::Captures<'_>| {
        CHARSET.replace(&cap[0], "${1}UTF-8").into_owned()
    })
    .as_bytes()
    .to_vec()
}

fn resource_href(href: &str) -> (&str, &str) {
    let cut = href.find(['#', '?']).unwrap_or(href.len());
    href.split_at(cut)
}

fn resolve(document: &str, href: &str) -> Option<String> {
    let (raw, _) = resource_href(href.trim());
    if raw.is_empty() || raw.starts_with("//") || raw.split('/').next()?.contains(':') {
        return None;
    }
    let path = percent_decode_str(raw).decode_utf8().ok()?;
    let mut parts = Vec::new();
    if !path.starts_with('/')
        && let Some((parent, _)) = document.rsplit_once('/')
    {
        parts.extend(parent.split('/'));
    }
    for piece in path.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part if part.contains(['\\', '\0']) => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn xml_base(path: &str, node: Node<'_, '_>) -> Option<String> {
    let mut base = path.to_owned();
    let mut inherited = node
        .ancestors()
        .filter_map(|n| n.attribute((XML, "base")))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    for value in inherited.drain(..).rev() {
        let directory = value
            .ends_with('/')
            .then(|| format!("{value}.crosspoint-base"));
        base = resolve(&base, directory.as_deref().unwrap_or(value))?;
    }
    Some(base)
}

fn relative_href(document: &str, target: &str, old: &str) -> String {
    let (path, suffix) = resource_href(old);
    let target = target.split('/').collect::<Vec<_>>();
    let (prefix, start) = if path.starts_with('/') {
        ("/".to_owned(), 0)
    } else {
        let base = document.rsplit_once('/').map(|(dir, _)| dir);
        let common = base
            .into_iter()
            .flat_map(|dir| dir.split('/'))
            .zip(target.iter().take(target.len() - 1))
            .take_while(|(a, b)| a == *b)
            .count();
        let parents = base.map_or(0, |dir| dir.split('/').count());
        ("../".repeat(parents - common), common)
    };
    let encoded = target[start..]
        .iter()
        .map(|s| utf8_percent_encode(s, URL_SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/");
    format!("{prefix}{encoded}{suffix}")
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn finish(text: &str, mut edits: Vec<Edit>) -> Result<Option<Vec<u8>>> {
    if edits.is_empty() {
        return Ok(None);
    }
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut cursor = 0;
    let mut output = String::with_capacity(text.len());
    for (range, replacement) in edits {
        output.push_str(text.get(cursor..range.start).ok_or_else(invalid)?);
        output.push_str(&replacement);
        cursor = range.end;
    }
    output.push_str(text.get(cursor..).ok_or_else(invalid)?);
    Ok(Some(write_utf8(output)))
}

fn name_is(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}

fn tag_prefix<'a>(text: &'a str, node: Node<'_, '_>) -> &'a str {
    text[node.range().start + 1..]
        .split(|c: char| c == '>' || c == '/' || c.is_whitespace())
        .next()
        .and_then(|name| {
            name.split_once(':')
                .map(|(prefix, _)| &name[..prefix.len() + 1])
        })
        .unwrap_or_default()
}

fn element_content(text: &str, node: Node<'_, '_>) -> Option<Range<usize>> {
    let range = node.range();
    let end = range.start + text[range.clone()].rfind("</")?;
    // Attribute values can contain '>'. Skip quoted values when scanning the opening tag.
    let mut quote = None;
    for (i, b) in text.as_bytes()[range.start..end]
        .iter()
        .copied()
        .enumerate()
    {
        match (quote, b) {
            (None, b'>') => return Some(range.start + i + 1..end),
            (None, b'\'' | b'"') => quote = Some(b),
            (Some(delimiter), b) if delimiter == b => quote = None,
            _ => {}
        }
    }
    None
}

fn tag_insert(text: &str, node: Node<'_, '_>, markup: String, edits: &mut Vec<Edit>) {
    if let Some(content) = element_content(text, node) {
        edits.push((content.end..content.end, markup));
    } else if text[node.range()].ends_with("/>") {
        let range = node.range();
        let split = range.end - 2;
        let tag = node.tag_name().name();
        let prefix = tag_prefix(text, node);
        edits.push((split..range.end, format!(">{markup}</{prefix}{tag}>")));
    }
}

fn is_font(path: &str) -> bool {
    matches!(
        files::extension(path).as_str(),
        "ttf" | "otf" | "woff" | "woff2" | "eot"
    )
}

fn font_media_type(media: &str) -> bool {
    let media = media.to_ascii_lowercase();
    media.starts_with("font/")
        || media.starts_with("application/font-")
        || media.starts_with("application/x-font-")
        || matches!(
            media.as_str(),
            "application/vnd.ms-opentype" | "application/vnd.ms-fontobject"
        )
}

fn package_identifier<'a>(root: Node<'a, '_>) -> Option<&'a str> {
    let key = root.attribute("unique-identifier");
    let mut ids = root.descendants().filter(|n| name_is(*n, "identifier"));
    let candidate = if let Some(key) = key {
        ids.find(|n| n.attribute("id") == Some(key))
    } else {
        ids.next()
    };
    candidate?.text().map(str::trim).filter(|id| !id.is_empty())
}

fn srcset(value: &str, mut rewrite: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut edits = Vec::new();
    let mut offset = 0;
    // The first token of each candidate is a URL. Commas inside a data URL belong to that token.
    while offset < value.len() {
        let tail = &value[offset..];
        let Some(start) = tail.find(|c: char| !c.is_ascii_whitespace() && c != ',') else {
            break;
        };
        let url = &tail[start..];
        let end = url
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(url.len());
        let candidate = url[..end].trim_end_matches(',');
        if let Some(new) = rewrite(candidate) {
            edits.push((offset + start..offset + start + candidate.len(), new));
        }
        offset += start + end;
        if candidate.len() == end {
            offset += value[offset..]
                .find(',')
                .map_or(value.len() - offset, |next| next + 1);
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut result = value.to_owned();
    for (range, new) in edits.into_iter().rev() {
        result.replace_range(range, &new);
    }
    Some(result)
}

impl Publication {
    pub(super) fn load(
        archive: &mut Archive<'_>,
        index: &HashMap<&str, &Member>,
        preserve_fonts: bool,
        budget: &Budget<'_>,
    ) -> Result<Self> {
        let mut publication = Self {
            preserve_fonts,
            ..Self::default()
        };
        if !preserve_fonts {
            publication
                .fonts
                .extend(index.keys().filter(|p| is_font(p)).map(|p| (*p).to_owned()));
        }
        let container = read_member(
            archive,
            index.get(CONTAINER).ok_or_else(invalid)?,
            MAX_DOCUMENT,
            budget,
        )?;
        let document = decode(&container)?;
        let document = parse(&document)?;
        for rootfile in document.descendants().filter(|n| name_is(*n, "rootfile")) {
            budget.check()?;
            let path = rootfile.attribute("full-path").ok_or_else(invalid)?;
            let path = if index.contains_key(path) {
                path.to_owned()
            } else {
                resolve("container.xml", path).ok_or_else(invalid)?
            };
            let member = index.get(path.as_str()).ok_or_else(invalid)?;
            if publication.packages.insert(path.clone()) {
                publication.load_package(archive, member, index, budget)?;
            }
        }
        if publication.packages.is_empty() {
            return Err(invalid());
        }
        if let Some(file) = index.get(ENCRYPTION) {
            let contents = read_member(archive, file, MAX_DOCUMENT, budget)?;
            publication.load_encryption(&contents, index)?;
        }
        if publication
            .packages
            .iter()
            .any(|path| publication.encrypted.contains(path))
        {
            return Err(invalid());
        }
        Ok(publication)
    }

    fn load_package(
        &mut self,
        archive: &mut Archive<'_>,
        package: &Member,
        index: &HashMap<&str, &Member>,
        budget: &Budget<'_>,
    ) -> Result<()> {
        let contents = read_member(archive, package, MAX_DOCUMENT, budget)?;
        let contents = decode(&contents)?;
        let document = parse(&contents)?;
        let root = document.root_element();
        if !name_is(root, "package") {
            return Err(invalid());
        }
        let id = package_identifier(root);
        for item in root.descendants().filter(|n| name_is(*n, "item")) {
            let Some(path) = xml_base(&package.path, item)
                .and_then(|base| resolve(&base, item.attribute("href")?))
            else {
                continue;
            };
            if !index.contains_key(path.as_str()) {
                continue;
            }
            let media = item.attribute("media-type").unwrap_or_default();
            if font_media_type(media) {
                if !self.preserve_fonts {
                    self.fonts.insert(path);
                }
            } else if matches!(media, "application/xhtml+xml" | "text/html") {
                self.html.insert(path);
            } else if media == "application/x-dtbncx+xml"
                && let Some(id) = id
            {
                self.ncx_ids.insert(path, id.to_owned());
            }
        }
        Ok(())
    }

    fn load_encryption(&mut self, bytes: &[u8], index: &HashMap<&str, &Member>) -> Result<()> {
        let contents = decode(bytes)?;
        let document = parse(&contents)?;
        let mut edits = Vec::new();
        let mut remaining = 0usize;
        for entry in document
            .descendants()
            .filter(|n| name_is(*n, "EncryptedData"))
        {
            let paths = entry
                .descendants()
                .filter(|n| name_is(*n, "CipherReference"))
                .filter_map(|n| n.attribute("URI"))
                .filter_map(|uri| {
                    let root = resolve("encryption.xml", uri);
                    if root
                        .as_ref()
                        .is_some_and(|p| index.contains_key(p.as_str()))
                    {
                        root
                    } else {
                        resolve(ENCRYPTION, uri)
                    }
                })
                .collect::<Vec<_>>();
            if !paths.is_empty() && paths.iter().all(|path| self.fonts.contains(path)) {
                edits.push((entry.range(), String::new()));
            } else {
                self.encrypted.extend(paths);
                remaining += 1;
            }
        }
        if !edits.is_empty() {
            self.drop_encryption =
                remaining == 0 && !document.descendants().any(|n| name_is(n, "EncryptedKey"));
            if !self.drop_encryption {
                self.encryption = finish(&contents, edits)?;
            }
        }
        Ok(())
    }

    pub(super) fn is_content(&self, path: &str) -> bool {
        self.html.contains(path)
            || matches!(files::extension(path).as_str(), "xhtml" | "html" | "htm")
    }

    fn reference(&self, base: &str, href: &str) -> Option<String> {
        let path = resolve(base, href)?;
        let replacement = self.images.get(&path)?;
        (path != *replacement).then(|| relative_href(base, replacement, href.trim()))
    }

    fn css<'a>(&self, base: &str, source: &'a str, strip_fonts: bool) -> Cow<'a, str> {
        // Consume CSS comments and string literals before considering rules or URLs inside them.
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r#"(?is)/\*.*?\*/|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|"#,
                r#"(?P<font>@font-face(?:\s|/\*.*?\*/)*\{(?:[^{}"']|"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')*\})|"#,
                r#"\burl\(\s*(?:"(?P<double>[^"]*)"|'(?P<single>[^']*)'|(?P<bare>[^'"()\s]+))\s*\)"#
            )).unwrap()
        });
        TOKEN.replace_all(source, |m: &regex::Captures<'_>| {
            if strip_fonts && !self.preserve_fonts && m.name("font").is_some() {
                return String::new();
            }
            let reference = ["double", "single", "bare"]
                .iter()
                .find_map(|group| m.name(group))
                .and_then(|url| self.reference(base, url.as_str()));
            reference.map_or_else(|| m[0].to_owned(), |new| format!("url(\"{new}\")"))
        })
    }

    fn image_matches(&self, base: &str, href: &str) -> bool {
        resolve(base, href).is_some_and(|path| self.images.contains_key(&path))
    }

    fn svg_image(&self, path: &str, node: Node<'_, '_>) -> Option<String> {
        let descendants = node
            .descendants()
            .skip(1)
            .filter(Node::is_element)
            .collect::<Vec<_>>();
        let mut images = descendants.iter().filter(|n| name_is(**n, "image"));
        let image = *images.next()?;
        if images.next().is_some()
            || descendants
                .iter()
                .any(|n| !matches!(n.tag_name().name(), "image" | "title" | "desc"))
            || image.attribute("transform").is_some()
            || node.attribute("transform").is_some()
        {
            return None;
        }
        let href = image
            .attribute("href")
            .or_else(|| image.attribute((XLINK, "href")))?;
        let base = xml_base(path, image)?;
        let resolved = resolve(&base, href)?;
        let new = self.images.get(&resolved)?;
        let alt = node
            .attribute("aria-label")
            .or_else(|| {
                node.children()
                    .find(|n| name_is(*n, "title"))
                    .and_then(|n| n.text())
            })
            .unwrap_or("");
        let href = relative_href(path, new, href);
        let attrs = ["id", "class"]
            .iter()
            .filter_map(|key| {
                node.attribute(*key)
                    .map(|value| format!(" {key}=\"{}\"", escape_xml(value)))
            })
            .collect::<String>();
        Some(format!(
            "<img xmlns=\"{XHTML}\" src=\"{}\" alt=\"{}\"{attrs}/>",
            escape_xml(&href),
            escape_xml(alt)
        ))
    }

    pub(super) fn rewrite_content(
        &self,
        path: &str,
        bytes: &[u8],
    ) -> Result<(Option<Vec<u8>>, bool)> {
        let contents = decode(bytes)?;
        let document = parse(&contents)?;
        let mut edits = Vec::new();
        let mut replaced_end = 0;
        let mut has_image = false;
        let (mut svg_count, mut svg_wrappers) = (0usize, 0usize);
        for node in document.descendants() {
            let range = node.range();
            if range.start < replaced_end {
                continue;
            }
            if node.is_comment() {
                if !node.ancestors().any(|parent| name_is(parent, "style")) {
                    edits.push((range, String::new()));
                }
                continue;
            }
            if !node.is_element() {
                continue;
            }
            if name_is(node, "svg") {
                has_image = true;
                svg_count += 1;
                if let Some(markup) = self.svg_image(path, node) {
                    svg_wrappers += 1;
                    replaced_end = range.end;
                    edits.push((range, markup));
                    continue;
                }
            }
            if name_is(node, "img") {
                has_image = true;
            }
            self.rewrite_node(path, &contents, node, &mut edits);
        }
        if has_image
            && !document
                .descendants()
                .any(|n| n.attribute("id") == Some(STYLE_ID))
            && let Some(head) = document.descendants().find(|n| name_is(*n, "head"))
        {
            let prefix = tag_prefix(&contents, head);
            tag_insert(
                &contents,
                head,
                format!(
                    "<{prefix}style id=\"{STYLE_ID}\" type=\"text/css\">{IMAGE_STYLE}</{prefix}style>"
                ),
                &mut edits,
            );
        }
        Ok((
            finish(&contents, edits)?,
            svg_count > 0 && svg_count == svg_wrappers,
        ))
    }

    fn rewrite_node(&self, path: &str, contents: &str, node: Node<'_, '_>, edits: &mut Vec<Edit>) {
        let Some(base) = xml_base(path, node) else {
            return;
        };
        if name_is(node, "style")
            && let Some(range) = element_content(contents, node)
        {
            let css = self.css(&base, &contents[range.clone()], true);
            if css != contents[range.clone()] {
                edits.push((range, css.into_owned()));
            }
        }
        let resized = name_is(node, "img")
            && node
                .attribute("src")
                .is_some_and(|src| self.image_matches(&base, src));
        for attr in node.attributes() {
            let key = attr.name();
            let value = attr.value();
            if resized && matches!(key, "width" | "height") {
                edits.push((attr.range(), String::new()));
                continue;
            }
            let new = match key {
                "style" => match self.css(&base, value, false) {
                    Cow::Owned(text) if text != value => Some(text),
                    _ => None,
                },
                "srcset" => srcset(value, |url| self.reference(&base, url)),
                "src" | "href" | "data" | "poster" | "background" | "longdesc"
                    if attr.namespace().is_none() || attr.namespace() == Some(XLINK) =>
                {
                    self.reference(&base, value)
                }
                _ => None,
            };
            if let Some(new) = new {
                edits.push((attr.range_value(), escape_xml(&new)));
            }
        }
    }

    fn rewrite_package(
        &self,
        path: &str,
        contents: &str,
        document: &Document<'_>,
    ) -> Result<Option<Vec<u8>>> {
        let mut edits = Vec::new();
        let mut covers = Vec::new();
        let root = document.root_element();
        for node in root.descendants().filter(|n| n.is_element()) {
            if name_is(node, "item") {
                let Some(base) = xml_base(path, node) else {
                    continue;
                };
                let Some(href) = node.attribute_node("href") else {
                    continue;
                };
                let Some(resolved) = resolve(&base, href.value()) else {
                    continue;
                };
                if self.fonts.contains(&resolved) {
                    edits.push((node.range(), String::new()));
                    continue;
                }
                if let Some(new) = self.images.get(&resolved) {
                    if *new != resolved {
                        edits.push((
                            href.range_value(),
                            escape_xml(&relative_href(&base, new, href.value())),
                        ));
                    }
                    if let Some(media) = node.attribute_node("media-type")
                        && media.value() != "image/jpeg"
                    {
                        edits.push((media.range_value(), "image/jpeg".to_owned()));
                    }
                }
                if let Some(prop) = node.attribute_node("properties")
                    && self.flattened.contains(&resolved)
                {
                    let codes = prop
                        .value()
                        .split_ascii_whitespace()
                        .filter(|code| *code != "svg")
                        .collect::<Vec<_>>();
                    if codes.is_empty() {
                        edits.push((prop.range(), String::new()));
                    } else if codes.join(" ") != prop.value() {
                        edits.push((prop.range_value(), escape_xml(&codes.join(" "))));
                    }
                }
                if let Some(id) = node.attribute("id")
                    && (self.images.contains_key(&resolved)
                        || node
                            .attribute("media-type")
                            .is_some_and(|media| media.starts_with("image/")))
                {
                    covers.push((
                        id,
                        resolved,
                        node.attribute("properties").is_some_and(|p| {
                            p.split_ascii_whitespace().any(|v| v == "cover-image")
                        }),
                    ));
                }
            } else {
                self.rewrite_node(path, contents, node, &mut edits);
            }
        }
        let metadata = root.children().find(|n| name_is(*n, "metadata"));
        if let Some(metadata) = metadata {
            let meta = metadata
                .children()
                .find(|n| name_is(*n, "meta") && n.attribute("name") == Some("cover"));
            let cover = covers
                .iter()
                .find(|(_, _, marked)| *marked)
                .or_else(|| {
                    covers
                        .iter()
                        .find(|(id, _, _)| meta.and_then(|n| n.attribute("content")) == Some(*id))
                })
                .or_else(|| {
                    covers.iter().find(|(id, path, _)| {
                        id.to_ascii_lowercase().contains("cover")
                            || path.to_ascii_lowercase().contains("cover")
                    })
                });
            if let Some((id, _, _)) = cover {
                let prefix = tag_prefix(contents, metadata);
                let markup = format!(
                    "<{prefix}meta name=\"cover\" content=\"{}\"/>",
                    escape_xml(id)
                );
                if let Some(meta) = meta {
                    if meta.attribute("content") != Some(id) {
                        edits.push((meta.range(), markup));
                    }
                } else {
                    tag_insert(contents, metadata, markup, &mut edits);
                }
            }
        }
        finish(contents, edits)
    }

    pub(super) fn rewrite_other(
        &mut self,
        archive: &mut Archive<'_>,
        member: &Member,
        budget: &Budget<'_>,
    ) -> Result<Option<Vec<u8>>> {
        let path = member.path.as_str();
        if path == ENCRYPTION {
            return Ok(self.encryption.take());
        }
        if self.encrypted.contains(path) {
            return Ok(None);
        }
        let extension = files::extension(path);
        if !self.packages.contains(path) && !matches!(extension.as_str(), "css" | "ncx" | "svg") {
            return Ok(None);
        }
        let bytes = read_member(archive, member, MAX_DOCUMENT, budget)?;
        let contents = decode(&bytes)?;
        if extension == "css" && !self.packages.contains(path) {
            return Ok(match self.css(path, &contents, true) {
                Cow::Owned(text) if text != contents => Some(write_utf8(text)),
                _ => None,
            });
        }
        let document = parse(&contents)?;
        if self.packages.contains(path) {
            return self.rewrite_package(path, &contents, &document);
        }
        let mut edits = Vec::new();
        for node in document.descendants().filter(Node::is_element) {
            if let Some(id) = self.ncx_ids.get(path)
                && name_is(node, "meta")
                && node.attribute("name") == Some("dtb:uid")
                && let Some(content) = node.attribute_node("content")
                && content.value() != id
            {
                edits.push((content.range_value(), escape_xml(id)));
            }
            self.rewrite_node(path, &contents, node, &mut edits);
        }
        finish(&contents, edits)
    }
}
