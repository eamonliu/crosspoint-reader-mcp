use super::{Budget, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use ttf_parser::{
    GlyphId, Tag,
    gpos::{PairAdjustment, PositioningSubtable},
    gsub::SubstitutionSubtable,
    kern::Format,
    opentype_layout::LayoutTable,
};

type Pairs = HashMap<(GlyphId, GlyphId), i64>;
type Profile = Vec<(u16, i8)>;
type Profiles = BTreeMap<u16, Profile>;

pub(super) struct Layout {
    glyphs: HashMap<GlyphId, Vec<u16>>,
    pairs: Pairs,
    units: u16,
    pub(super) ligatures: Vec<(u32, u32)>,
}
#[derive(Default)]
pub(super) struct Kerning {
    pub(super) left: Vec<(u16, u8)>,
    pub(super) right: Vec<(u16, u8)>,
    pub(super) left_classes: u8,
    pub(super) right_classes: u8,
    pub(super) matrix: Vec<i8>,
}

pub(super) fn extract(
    font: &ttf_parser::Face<'_>,
    face: &freetype::Face<&[u8]>,
    cmap: &[(u32, GlyphId)],
    budget: &Budget,
) -> Result<Layout> {
    let mut glyphs = HashMap::<GlyphId, Vec<u16>>::new();
    for &(cp, glyph) in cmap {
        if let Ok(cp) = u16::try_from(cp) {
            glyphs.entry(glyph).or_default().push(cp);
        }
    }
    let mut pairs = Pairs::new();
    if let Some(kern) = font.tables().kern {
        for sub in kern.subtables {
            budget.check()?;
            if let Format::Format0(sub) = sub.format {
                for pair in sub.pairs {
                    if glyphs.contains_key(&pair.left()) && glyphs.contains_key(&pair.right()) {
                        add_pair(&mut pairs, pair.left(), pair.right(), pair.value)?;
                    }
                }
            }
        }
    }
    if let Some(gpos) = font.tables().gpos {
        for index in lookups(gpos, &[Tag::from_bytes(b"kern")]) {
            let Some(lookup) = gpos.lookups.get(index) else {
                continue;
            };
            for sub in lookup.subtables.into_iter::<PositioningSubtable>() {
                budget.check()?;
                if let PositioningSubtable::Pair(adjustment) = sub {
                    collect_pairs(adjustment, &glyphs, &mut pairs, budget)?;
                }
            }
        }
    }
    let ligatures = ligatures(font, face, cmap, budget)?;
    Ok(Layout {
        glyphs,
        pairs,
        units: font.units_per_em(),
        ligatures,
    })
}

fn lookups(table: LayoutTable<'_>, tags: &[Tag]) -> BTreeSet<u16> {
    table
        .features
        .into_iter()
        .filter(|f| tags.contains(&f.tag))
        .flat_map(|f| f.lookup_indices)
        .collect()
}

fn add_pair(pairs: &mut Pairs, l: GlyphId, r: GlyphId, value: i16) -> Result<()> {
    if value != 0 {
        *pairs.entry((l, r)).or_default() += i64::from(value);
        if pairs.len() > 1_000_000 {
            return Err(super::output_too_large());
        }
    }
    Ok(())
}

fn collect_pairs(
    adjustment: PairAdjustment<'_>,
    glyphs: &HashMap<GlyphId, Vec<u16>>,
    pairs: &mut Pairs,
    budget: &Budget,
) -> Result<()> {
    match adjustment {
        PairAdjustment::Format1 { coverage, sets } => {
            for &left in glyphs.keys() {
                budget.check()?;
                let Some(set) = coverage.get(left).and_then(|i| sets.get(i)) else {
                    continue;
                };
                for &right in glyphs.keys() {
                    if let Some((a, _)) = set.get(right) {
                        add_pair(pairs, left, right, a.x_advance)?;
                    }
                }
            }
        }
        PairAdjustment::Format2 {
            coverage,
            classes,
            matrix,
        } => {
            let (mut left, mut right) = (
                BTreeMap::<u16, Vec<GlyphId>>::new(),
                BTreeMap::<u16, Vec<GlyphId>>::new(),
            );
            for &glyph in glyphs.keys() {
                if coverage.contains(glyph) {
                    left.entry(classes.0.get(glyph)).or_default().push(glyph);
                }
                right.entry(classes.1.get(glyph)).or_default().push(glyph);
            }
            for (&l, left) in &left {
                budget.check()?;
                for (&r, right) in &right {
                    let Some((value, _)) = matrix.get((l, r)).filter(|(v, _)| v.x_advance != 0)
                    else {
                        continue;
                    };
                    for &l in left {
                        budget.check()?;
                        for &r in right {
                            add_pair(pairs, l, r, value.x_advance)?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

impl Layout {
    pub(super) fn kerning(&self, points: u8) -> Kerning {
        let scale = f64::from(points) * 150.0 / 72.0 / f64::from(self.units) * 16.0;
        let (mut left, mut right) = (Profiles::new(), Profiles::new());
        let mut count = 0;
        for (&(l, r), &value) in &self.pairs {
            let adjust = (value as f64 * scale)
                .round_ties_even()
                .clamp(-128.0, 127.0) as i8;
            if adjust == 0 {
                continue;
            }
            for &l in &self.glyphs[&l] {
                for &r in &self.glyphs[&r] {
                    left.entry(l).or_default().push((r, adjust));
                    right.entry(r).or_default().push((l, adjust));
                    count += 1;
                    if count > 1_000_000 {
                        return Kerning::default();
                    }
                }
            }
        }
        let (Some((left, rows)), Some((right, cols))) = (classify(left), classify(right)) else {
            return Kerning::default();
        };
        let mut matrix = vec![0; rows.len() * cols.len()];
        let col_ids: HashMap<_, _> = right.iter().copied().collect();
        for (index, profile) in rows.iter().enumerate() {
            for &(cp, adjust) in profile {
                matrix[index * cols.len() + usize::from(col_ids[&cp] - 1)] = adjust;
            }
        }
        Kerning {
            left,
            right,
            left_classes: rows.len() as u8,
            right_classes: cols.len() as u8,
            matrix,
        }
    }
}

type Classified = (Vec<(u16, u8)>, Vec<Profile>);
fn classify(profiles: Profiles) -> Option<Classified> {
    let mut classes = HashMap::<Profile, u8>::new();
    let mut rows = Vec::new();
    let mut entries = Vec::new();
    for (cp, mut profile) in profiles {
        profile.sort_unstable();
        let id = if let Some(&id) = classes.get(&profile) {
            id
        } else {
            let next = u8::try_from(rows.len() + 1).ok()?;
            rows.push(profile.clone());
            classes.insert(profile, next);
            next
        };
        entries.push((cp, id));
    }
    Some((entries, rows))
}

fn ligatures(
    font: &ttf_parser::Face<'_>,
    face: &freetype::Face<&[u8]>,
    cmap: &[(u32, GlyphId)],
    budget: &Budget,
) -> Result<Vec<(u32, u32)>> {
    let Some(gsub) = font.tables().gsub else {
        return Ok(Vec::new());
    };
    let codepoints: BTreeSet<_> = cmap
        .iter()
        .filter_map(|(cp, _)| u16::try_from(*cp).ok())
        .collect();
    let all: BTreeMap<_, _> = face
        .chars()
        .filter_map(|(cp, g)| {
            Some((
                GlyphId(u16::try_from(g.get()).ok()?),
                u32::try_from(cp).ok()?,
            ))
        })
        .collect();
    let mut found = BTreeMap::<Vec<u16>, u16>::new();
    for index in lookups(gsub, &[Tag::from_bytes(b"liga"), Tag::from_bytes(b"rlig")]) {
        let Some(lookup) = gsub.lookups.get(index) else {
            continue;
        };
        for sub in lookup.subtables.into_iter::<SubstitutionSubtable>() {
            budget.check()?;
            let SubstitutionSubtable::Ligature(sub) = sub else {
                continue;
            };
            for (&glyph, &cp) in &all {
                let Ok(cp) = u16::try_from(cp) else { continue };
                if !codepoints.contains(&cp) {
                    continue;
                }
                let Some(set) = sub
                    .coverage
                    .get(glyph)
                    .and_then(|i| sub.ligature_sets.get(i))
                else {
                    continue;
                };
                for lig in set {
                    let sequence: Option<Vec<u16>> = std::iter::once(Some(cp))
                        .chain(
                            lig.components
                                .into_iter()
                                .map(|id| all.get(&id).and_then(|&cp| u16::try_from(cp).ok())),
                        )
                        .collect();
                    let Some(sequence) = sequence.filter(|seq| {
                        seq.len() >= 2 && seq.iter().all(|cp| codepoints.contains(cp))
                    }) else {
                        continue;
                    };
                    let output = match all.get(&lig.glyph) {
                        Some(&value) => u16::try_from(value).ok(),
                        None => conventional_ligature(&sequence),
                    };
                    if let Some(output) = output.filter(|cp| codepoints.contains(cp)) {
                        found.insert(sequence, output);
                    }
                }
            }
        }
    }
    let mut entries = Vec::new();
    for (seq, &out) in &found {
        let last = seq.len() - 1;
        let first = if last == 1 {
            Some(seq[0])
        } else {
            found.get(&seq[..last]).copied()
        };
        if let Some(first) = first {
            entries.push((
                u32::from(first) << 16 | u32::from(seq[last]),
                u32::from(out),
            ));
        }
    }
    entries.sort_unstable();
    entries.truncate(255);
    Ok(entries)
}

fn conventional_ligature(seq: &[u16]) -> Option<u16> {
    Some(match seq {
        [102, 102] => 0xfb00,
        [102, 105] => 0xfb01,
        [102, 108] => 0xfb02,
        [102, 102, 105] => 0xfb03,
        [102, 102, 108] => 0xfb04,
        [383, 116] => 0xfb05,
        [115, 116] => 0xfb06,
        _ => return None,
    })
}
