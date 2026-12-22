//! The TrueType subsetter (Go: pkg/font/install.go, `ttfTables` and `subsetGlyphTables` to
//! `glyfAndLoca`, and `subsetWithReader`). Only `glyf` and `loca` are rebuilt; glyph IDs stay.
//!
//! Go reads the installed font by name; here the caller passes its bytes, so the name checks are
//! the repository's. Glyphs may share `glyf` bytes, so the rebuilt `glyf` is held to the table cap
//! while it grows (Go refuses it only when it writes the font). The table copies, the rebuilt
//! tables and the output are charged to the ledger.

use super::ttf::{Table, Tables, copy_bytes, create_ttf, go_quote, tag_str, validate_sfnt_header};
use super::{MAX_FONT_FILE_SIZE, MAX_FONT_TABLE_COUNT, MAX_FONT_TABLE_SIZE, bad_data, wrap};
use crate::error::Error;
use crate::ledger::{Bytes, Held, Mem};
use crate::write::check;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

const COMPOUND_ARG_WORDS: u16 = 0x0001;
const COMPOUND_SCALE: u16 = 0x0008;
const COMPOUND_MORE_COMPONENTS: u16 = 0x0020;
const COMPOUND_XY_SCALE: u16 = 0x0040;
const COMPOUND_TWO_BY_TWO: u16 = 0x0080;
const COMPOUND_INSTRUCTIONS: u16 = 0x0100;
const MAX_COMPOUND_GLYPH_DEPTH: usize = 64;

/// `ttfTables`: the tables of the font file `bb`, with the checksums of its directory.
fn ttf_tables(table_count: usize, bb: &[u8], held: &mut Held) -> Result<Tables, Error> {
    let len = bb.len();
    if len < 12 {
        return fail!("font header: expected at least 12 bytes, got {len}");
    }
    if len as u64 > MAX_FONT_FILE_SIZE {
        return fail!("font size {len} exceeds limit {MAX_FONT_FILE_SIZE}");
    }
    if table_count == 0 || table_count > MAX_FONT_TABLE_COUNT || table_count > (len - 12) / 16 {
        return fail!("table count {table_count} exceeds font size {len}");
    }
    let mut tables = Tables::new();
    let mut total_size = 0u64;
    for entry in bb[12..].chunks_exact(16).take(table_count) {
        let tag = &entry[..4];
        if tables.contains_key(tag) {
            let tag = go_quote(tag);
            return fail!("duplicate table tag {tag}");
        }
        let chksum = be32(entry, 4)?;
        let off = be32(entry, 8)?;
        let size = be32(entry, 12)?;
        let name = tag_str(tag);
        if size > MAX_FONT_TABLE_SIZE {
            return fail!("table {name}: size {size} exceeds limit {MAX_FONT_TABLE_SIZE}");
        }
        // Cannot wrap: `size` is at most the table cap.
        let padded = (size + 3) & !3;
        let end = u64::from(off) + u64::from(padded);
        if end > len as u64 {
            return fail!("table {name} at offset {off}: size {padded} exceeds font size {len}");
        }
        total_size += u64::from(padded);
        if total_size > MAX_FONT_FILE_SIZE {
            return fail!("font table data size {total_size} exceeds limit {MAX_FONT_FILE_SIZE}");
        }
        held.grow_by(u64::from(padded))?;
        let data = copy_bytes(&bb[off as usize..end as usize])?;
        let table = Table {
            chksum,
            off,
            size,
            padded,
            data,
        };
        tables.insert(tag.to_vec(), table);
    }
    Ok(tables)
}

/// `tableUint16At`.
fn be16(data: &[u8], off: usize) -> Result<u16, Error> {
    match data.get(off..).and_then(|d| d.first_chunk()) {
        Some(b) => Ok(u16::from_be_bytes(*b)),
        None => {
            let len = data.len();
            fail!("offset {off}: need 2 bytes, table length {len}")
        }
    }
}

/// `tableUint32At`.
fn be32(data: &[u8], off: usize) -> Result<u32, Error> {
    match data.get(off..).and_then(|d| d.first_chunk()) {
        Some(b) => Ok(u32::from_be_bytes(*b)),
        None => {
            let len = data.len();
            fail!("offset {off}: need 4 bytes, table length {len}")
        }
    }
}

/// The validated tables the glyphs are read from (Go `subsetGlyphTables`).
struct GlyphTables<'a> {
    loca: &'a Table,
    glyf: &'a Table,
    num_glyphs: usize,
    loca_format: u16,
}

/// `requiredGlyphTable`.
fn required_glyph_table<'a>(
    tables: &'a Tables,
    tag: &str,
    min_size: usize,
) -> Result<&'a Table, Error> {
    let Some(t) = tables.get(tag.as_bytes()) else {
        return fail!("missing {tag} table");
    };
    if (t.size as usize) < min_size || t.data.len() < min_size {
        let size = t.size;
        return fail!("{tag} table: expected at least {min_size} bytes, got {size}");
    }
    Ok(t)
}

/// `subsetGlyphTableInfo`.
fn glyph_table_info(tables: &Tables) -> Result<GlyphTables<'_>, Error> {
    let head = required_glyph_table(tables, "head", 52)?;
    let maxp = required_glyph_table(tables, "maxp", 6)?;
    let loca = required_glyph_table(tables, "loca", 2)?;
    let glyf = required_glyph_table(tables, "glyf", 0)?;

    let format = wrap(be16(&head.data, 50), "head table indexToLocFormat")?;
    if format > 1 {
        return fail!("head table indexToLocFormat: expected 0 or 1, got {format}");
    }
    let num_glyphs = usize::from(wrap(be16(&maxp.data, 4), "maxp table numGlyphs")?);
    if num_glyphs == 0 {
        return bad_data("maxp table numGlyphs: expected at least 1");
    }
    let entry_size = if format == 1 { 4 } else { 2 };
    let need = (num_glyphs + 1) * entry_size;
    if (loca.size as usize) < need || loca.data.len() < need {
        let size = loca.size;
        return fail!(
            "loca table: expected at least {need} bytes for {num_glyphs} glyphs, got {size}"
        );
    }
    if glyf.size as usize > glyf.data.len() {
        let (size, len) = (glyf.size, glyf.data.len());
        return fail!("glyf table: size {size} exceeds data length {len}");
    }
    Ok(GlyphTables {
        loca,
        glyf,
        num_glyphs,
        loca_format: format,
    })
}

/// `locaOffset`.
fn loca_offset(info: &GlyphTables<'_>, index: usize) -> Result<usize, Error> {
    let n = info.num_glyphs;
    if index > n {
        return fail!("loca index {index} outside 0..{n}");
    }
    let data = &info.loca.data;
    let offset = if info.loca_format == 0 {
        be16(data, index * 2).map(|v| 2 * usize::from(v))
    } else {
        be32(data, index * 4).map(|v| v as usize)
    };
    offset.map_err(|e| e.context(format!("loca index {index}")))
}

/// `glyphRange` and `glyphData`: where glyph `gid` is in `glyf`, and its bytes.
fn glyph_range<'a>(info: &GlyphTables<'a>, gid: usize) -> Result<&'a [u8], Error> {
    let n = info.num_glyphs;
    if gid >= n {
        return fail!("glyph ID {gid} outside 0..{}", n - 1);
    }
    let from = loca_offset(info, gid)?;
    let thru = loca_offset(info, gid + 1)?;
    if thru < from {
        return fail!("glyph {gid}: descending offsets {from}-{thru}");
    }
    let size = info.glyf.size;
    if thru > size as usize {
        return fail!("glyph {gid}: offset {thru} exceeds glyf size {size}");
    }
    Ok(&info.glyf.data[from..thru])
}

/// `encodeGlyfOffset`: a `loca` entry of format 0 or 1.
fn encode_glyf_offset(off: u64, format: u16) -> Result<Vec<u8>, Error> {
    match format {
        0 => {
            if !off.is_multiple_of(2) {
                return fail!("short loca offset {off} is not 2-byte aligned");
            }
            match u16::try_from(off / 2) {
                Ok(v) => Ok(v.to_be_bytes().to_vec()),
                Err(_) => fail!("short loca offset {off} exceeds uint16 encoding"),
            }
        }
        1 => match u32::try_from(off) {
            Ok(v) => Ok(v.to_be_bytes().to_vec()),
            Err(_) => fail!("long loca offset {off} exceeds uint32"),
        },
        _ => fail!("loca format: expected 0 or 1, got {format}"),
    }
}

/// `writeGlyfOffset`.
fn write_glyf_offset(buf: &mut Vec<u8>, off: u64, format: u16) -> Result<(), Error> {
    buf.extend_from_slice(&encode_glyf_offset(off, format)?);
    Ok(())
}

/// `nextGlyfOffset`.
fn next_glyf_offset(off: u64, glyph_len: usize, format: u16) -> Result<u64, Error> {
    let Some(next) = off.checked_add(glyph_len as u64) else {
        return fail!("glyf offset {off} plus length {glyph_len} overflows uint64");
    };
    encode_glyf_offset(next, format)?;
    Ok(next)
}

/// `rebuiltTableData` into a table: `bb` padded to four, with its logical size.
fn set_table_data(tables: &mut Tables, tag: &str, mut bb: Vec<u8>) -> Result<(), Error> {
    let size = bb.len();
    let padded = size.next_multiple_of(4);
    let (Ok(size), Ok(padded32)) = (u32::try_from(size), u32::try_from(padded)) else {
        return fail!("{tag} table length {size} exceeds uint32");
    };
    bb.try_reserve_exact(padded - bb.len())?;
    bb.resize(padded, 0);
    if let Some(t) = tables.get_mut(tag.as_bytes()) {
        t.size = size;
        t.padded = padded32;
        t.data = bb;
    }
    Ok(())
}

/// `compoundTransformSize`.
fn compound_transform_size(flags: u16) -> Result<usize, Error> {
    let (mut size, mut count) = (0, 0);
    let transforms = [
        (COMPOUND_SCALE, 2),
        (COMPOUND_XY_SCALE, 4),
        (COMPOUND_TWO_BY_TWO, 8),
    ];
    for (flag, n) in transforms {
        if flags & flag != 0 {
            (size, count) = (n, count + 1);
        }
    }
    if count > 1 {
        return fail!("compound glyph: conflicting transform flags {flags:#x}");
    }
    Ok(size)
}

/// `compoundComponent`: the flags and glyph ID of the record at `off`, and where it ends.
fn compound_component(bb: &[u8], off: usize) -> Result<(u16, u16, usize), Error> {
    let len = bb.len();
    let Some(&[f0, f1, g0, g1]) = bb.get(off..).and_then(|d| d.first_chunk()) else {
        return fail!("component at offset {off}: need 4 bytes, glyph length {len}");
    };
    let flags = u16::from_be_bytes([f0, f1]);
    let gid = u16::from_be_bytes([g0, g1]);
    if flags & COMPOUND_INSTRUCTIONS != 0 && flags & COMPOUND_MORE_COMPONENTS != 0 {
        return fail!("component at offset {off}: instructions flag before final component");
    }
    let arg_size = if flags & COMPOUND_ARG_WORDS != 0 {
        4
    } else {
        2
    };
    let next = off + 4 + arg_size + compound_transform_size(flags)?;
    if next > len {
        let record = next - off;
        return fail!(
            "component at offset {off}: record length {record} exceeds glyph length {len}"
        );
    }
    Ok((flags, gid, next))
}

/// `validateCompoundInstructions`.
fn validate_compound_instructions(bb: &[u8], off: usize, flags: u16) -> Result<(), Error> {
    if flags & COMPOUND_INSTRUCTIONS == 0 {
        return Ok(());
    }
    let len = bb.len();
    let Ok(n) = be16(bb, off) else {
        return fail!("compound instructions at offset {off}: missing length");
    };
    if off + 2 + usize::from(n) > len {
        return fail!(
            "compound instructions at offset {off}: length {n} exceeds glyph length {len}"
        );
    }
    Ok(())
}

/// `compoundGlyph`: whether the glyph `bb` has a negative contour count.
fn compound_glyph(bb: &[u8]) -> Result<bool, Error> {
    let len = bb.len();
    if len == 0 {
        return Ok(false);
    }
    if len < 10 {
        return fail!("glyph header: expected at least 10 bytes, got {len}");
    }
    Ok(bb[0] & 0x80 != 0)
}

/// `resolveCompoundGlyph`: adds the components of `bb` to `used`. A glyph that is in `used` is
/// not walked again, which ends a cycle.
fn resolve_compound_glyph(
    gid: u16,
    bb: &[u8],
    used: &mut BTreeSet<u16>,
    info: &GlyphTables<'_>,
    depth: usize,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    if depth >= MAX_COMPOUND_GLYPH_DEPTH {
        return fail!("glyph {gid}: compound nesting exceeds {MAX_COMPOUND_GLYPH_DEPTH}");
    }
    let in_glyph = |e: Error| e.context(format!("glyph {gid}"));
    if !compound_glyph(bb).map_err(in_glyph)? {
        return fail!("glyph {gid}: expected compound glyph");
    }
    let mut off = 10;
    loop {
        check(cancel)?;
        let (flags, component, next) = compound_component(bb, off).map_err(in_glyph)?;
        off = next;
        if !used.contains(&component) {
            let in_component = |e: Error| e.context(format!("glyph {gid} component {component}"));
            let data = glyph_range(info, usize::from(component));
            let data = data.map_err(in_component)?;
            used.insert(component);
            if compound_glyph(data).map_err(in_component)? {
                resolve_compound_glyph(component, data, used, info, depth + 1, cancel)?;
            }
        }
        if flags & COMPOUND_MORE_COMPONENTS == 0 {
            return validate_compound_instructions(bb, off, flags).map_err(in_glyph);
        }
    }
}

/// `sortedUsedGlyphIDs`: `.notdef`, then the other used glyphs.
fn sorted_used_glyph_ids(used: &BTreeSet<u16>) -> Vec<u16> {
    let others = used.iter().copied().filter(|&gid| gid != 0);
    std::iter::once(0).chain(others).collect()
}

/// `resolveCompoundGlyphs`.
fn resolve_compound_glyphs(
    used: &mut BTreeSet<u16>,
    info: &GlyphTables<'_>,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    for gid in sorted_used_glyph_ids(used) {
        check(cancel)?;
        let bb = glyph_range(info, usize::from(gid))?;
        let compound = compound_glyph(bb);
        if compound.map_err(|e| e.context(format!("glyph {gid}")))? {
            resolve_compound_glyph(gid, bb, used, info, 0, cancel)?;
        }
    }
    Ok(())
}

/// `glyfAndLoca`: rebuilds `glyf` with the used glyphs and their components, and `loca` to match.
fn glyf_and_loca(
    tables: &mut Tables,
    mut used: BTreeSet<u16>,
    held: &mut Held,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let info = wrap(glyph_table_info(tables), "validate glyph tables")?;
    let resolved = resolve_compound_glyphs(&mut used, &info, cancel);
    wrap(resolved, "resolve compound glyphs")?;
    let format = info.loca_format;

    // At most 65536 entries of 4 bytes.
    let loca_len = (info.num_glyphs + 1) * if format == 1 { 4 } else { 2 };
    held.grow_by(loca_len as u64)?;
    let mut loca = Vec::new();
    loca.try_reserve_exact(loca_len)?;
    let mut glyf = Vec::new();
    let mut off = 0u64;
    let mut pending = 0;

    for gid in sorted_used_glyph_ids(&used) {
        check(cancel)?;
        let gid = usize::from(gid);
        let glyph = glyph_range(&info, gid);
        let glyph = glyph.map_err(|e| e.context(format!("copy glyph {gid}")))?;
        if glyph.is_empty() {
            continue;
        }
        // We have a glyph outline.
        for _ in pending..gid {
            write_glyf_offset(&mut loca, off, format)?;
        }
        let next = next_glyf_offset(off, glyph.len(), format)
            .map_err(|e| e.context(format!("rebuild glyph {gid} offset")))?;
        if next > u64::from(MAX_FONT_TABLE_SIZE) {
            return fail!("table glyf: size {next} exceeds limit {MAX_FONT_TABLE_SIZE}");
        }
        held.grow_by(glyph.len() as u64)?;
        glyf.try_reserve(glyph.len())?;
        glyf.extend_from_slice(glyph);
        write_glyf_offset(&mut loca, off, format)?;
        off = next;
        pending = gid + 1;
    }
    for _ in pending..=info.num_glyphs {
        write_glyf_offset(&mut loca, off, format)?;
    }

    set_table_data(tables, "loca", loca)?;
    set_table_data(tables, "glyf", glyf)
}

/// `subsetWithReader`: the font file `font_file` with the outlines of the glyphs in `used`,
/// `.notdef` and their components only. For the parity oracle and the embedder; not part of the
/// API.
#[doc(hidden)]
pub fn subset(
    font_file: &[u8],
    used: &BTreeSet<u16>,
    mem: &Mem,
    cancel: &AtomicBool,
) -> Result<Bytes, Error> {
    check(cancel)?;
    let Some(header) = font_file.get(..12) else {
        let len = font_file.len();
        let e = invalid!("expected at least 12 bytes, got {len}");
        return Err(e.context("parse header"));
    };
    check(cancel)?;
    wrap(validate_sfnt_header(header), "parse header")?;
    let table_count = usize::from(be16(header, 4)?);
    let mut working = mem.hold();
    let tables = ttf_tables(table_count, font_file, &mut working);
    let mut tables = wrap(tables, "parse tables")?;
    check(cancel)?;
    let rebuilt = glyf_and_loca(&mut tables, used.clone(), &mut working, cancel);
    wrap(rebuilt, "subset glyphs")?;
    check(cancel)?;
    let directory = 12 + 16 * tables.len() as u64;
    let size = directory + tables.values().map(|t| u64::from(t.padded)).sum::<u64>();
    let held = mem.charge(size)?;
    let bb = wrap(create_ttf(header, &mut tables), "rebuild font")?;
    check(cancel)?;
    let len = bb.len();
    Ok(Bytes::new(bb, len, Some(held)))
}

#[cfg(test)]
mod tests {
    use super::super::roboto;
    use super::super::ttf::header_and_tables;
    use super::*;

    fn run(font: &[u8], used: &[u16]) -> Result<Bytes, Error> {
        let used = used.iter().copied().collect();
        let mem = Mem::with_max(64 << 20);
        subset(font, &used, &mem, &AtomicBool::new(false))
    }

    /// `r` failed with invalid font data whose message has `ctx`.
    fn invalid_with<T>(r: Result<T, Error>, ctx: &str) {
        let msg = r.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(msg.contains(ctx), "want {ctx:?}, got {msg:?}");
        assert!(msg.ends_with("invalid font data"), "{msg:?}");
    }

    /// `tableForTestData`.
    fn table_for(data: &[u8]) -> Table {
        let mut padded = data.to_vec();
        padded.resize(data.len().next_multiple_of(4), 0);
        Table {
            chksum: 0,
            off: 0,
            size: data.len() as u32,
            padded: padded.len() as u32,
            data: padded,
        }
    }

    /// `glyphTablesForTest`.
    fn glyph_tables(num_glyphs: u16, format: u16, loca: &[u8], glyf: &[u8]) -> Tables {
        let mut head = [0; 52];
        head[50..].copy_from_slice(&format.to_be_bytes());
        let mut maxp = [0; 6];
        maxp[4..].copy_from_slice(&num_glyphs.to_be_bytes());
        Tables::from([
            (b"head".to_vec(), table_for(&head)),
            (b"maxp".to_vec(), table_for(&maxp)),
            (b"loca".to_vec(), table_for(loca)),
            (b"glyf".to_vec(), table_for(glyf)),
        ])
    }

    fn short_loca(offsets: &[u16]) -> Vec<u8> {
        offsets.iter().flat_map(|o| (o / 2).to_be_bytes()).collect()
    }

    fn header(table_count: u16) -> Vec<u8> {
        let mut h = vec![0; 12];
        h[..4].copy_from_slice(b"\x00\x01\x00\x00");
        h[4..6].copy_from_slice(&table_count.to_be_bytes());
        h
    }

    fn font_of(mut tables: Tables) -> Vec<u8> {
        let h = header(tables.len() as u16);
        create_ttf(&h, &mut tables).expect("builds")
    }

    /// `compoundGlyphForTest`.
    fn compound(flags: u16, component: u16) -> Vec<u8> {
        let mut bb = vec![0; 10];
        bb[..2].copy_from_slice(&[0xFF, 0xFF]);
        bb.extend_from_slice(&flags.to_be_bytes());
        bb.extend_from_slice(&component.to_be_bytes());
        let args = if flags & COMPOUND_ARG_WORDS != 0 {
            4
        } else {
            2
        };
        let transform = compound_transform_size(flags).unwrap_or(0);
        bb.resize(bb.len() + args + transform, 0);
        if flags & COMPOUND_INSTRUCTIONS != 0 {
            bb.extend_from_slice(&[0, 0]);
        }
        bb
    }

    /// The tables of a font with these glyphs, short `loca`.
    fn glyphs_font(glyphs: &[Vec<u8>]) -> Tables {
        let mut offsets = vec![0];
        let mut glyf = Vec::new();
        for g in glyphs {
            glyf.extend_from_slice(g);
            offsets.push(glyf.len() as u16);
        }
        let n = glyphs.len() as u16;
        glyph_tables(n, 0, &short_loca(&offsets), &glyf)
    }

    /// The `glyf` bytes of each glyph of the font file `bb`.
    fn glyphs_of(bb: &[u8]) -> Vec<Vec<u8>> {
        let size = bb.len() as i64;
        let (_, tables) = header_and_tables(bb, 0, size).expect("parses");
        let info = glyph_table_info(&tables).expect("glyph tables");
        let glyph = |gid| glyph_range(&info, gid).expect("glyph").to_vec();
        (0..info.num_glyphs).map(glyph).collect()
    }

    fn resolve(used: &[u16], tables: &Tables) -> Result<BTreeSet<u16>, Error> {
        let info = glyph_table_info(tables)?;
        let mut used = used.iter().copied().collect();
        resolve_compound_glyphs(&mut used, &info, &AtomicBool::new(false))?;
        Ok(used)
    }

    /// `TestCheckedTableReadsRejectInvalidOffsets`, less the `nil` and negative cases.
    #[test]
    fn table_reads_check_offsets() {
        invalid_with(be16(&[0, 1, 2], 2), "need 2 bytes");
        invalid_with(be32(&[0, 1, 2], 0), "need 4 bytes");
    }

    /// The duplicate tag case of `ttfTables`.
    #[test]
    fn ttf_tables_rejects_duplicate_tags() {
        let mut bb = header(2);
        bb.resize(44, 0);
        for at in [12, 28] {
            bb[at..at + 4].copy_from_slice(b"name");
            bb[at + 8..at + 12].copy_from_slice(&44u32.to_be_bytes());
        }
        let mut held = Mem::with_max(100).hold();
        invalid_with(ttf_tables(2, &bb, &mut held), "duplicate table tag");
        invalid_with(ttf_tables(3, &bb, &mut held), "table count");
    }

    /// `TestSubsetGlyphTableInfoRejectsMalformedTables`.
    #[test]
    fn glyph_table_info_rejects_malformed_tables() {
        let cases: [(&[u8], Option<Table>, &str); 4] = [
            (b"head", None, "missing head table"),
            (b"head", Some(table_for(&[0; 10])), "head table"),
            (b"maxp", Some(table_for(&[0; 4])), "maxp table"),
            (b"loca", Some(table_for(&short_loca(&[0]))), "loca table"),
        ];
        for (tag, table, want) in cases {
            let mut tables = glyph_tables(1, 0, &short_loca(&[0, 0]), &[]);
            match table {
                Some(t) => tables.insert(tag.to_vec(), t),
                None => tables.remove(tag),
            };
            invalid_with(glyph_table_info(&tables), want);
        }
        let loca = short_loca(&[0, 0]);
        let format = glyph_tables(1, 2, &loca, &[]);
        invalid_with(glyph_table_info(&format), "indexToLocFormat");
        let empty = glyph_tables(0, 0, &loca, &[]);
        invalid_with(glyph_table_info(&empty), "numGlyphs");
    }

    /// `TestGlyphRangeRejectsInvalidGlyphsAndOffsets`.
    #[test]
    fn glyph_range_rejects_invalid_glyphs_and_offsets() {
        let cases: [(u16, &[u16], usize, usize, &str); 3] = [
            (1, &[0, 0], 0, 1, "glyph ID 1"),
            (2, &[0, 4, 2], 4, 1, "descending offsets"),
            (1, &[0, 6], 4, 0, "exceeds glyf size"),
        ];
        for (n, offsets, glyf_size, gid, want) in cases {
            let glyf = vec![0; glyf_size];
            let tables = glyph_tables(n, 0, &short_loca(offsets), &glyf);
            let info = glyph_table_info(&tables).expect("glyph tables");
            invalid_with(glyph_range(&info, gid), want);
        }
    }

    /// `TestResolveCompoundGlyphAddsComponentsSafely`, and a composite of composites.
    #[test]
    fn resolve_adds_the_component_closure() {
        let simple = vec![0; 10];
        let two = glyphs_font(&[compound(0, 1), simple.clone()]);
        assert_eq!(resolve(&[], &two), Ok(BTreeSet::from([1])));

        let mut first = compound(COMPOUND_MORE_COMPONENTS, 2);
        first.extend_from_slice(&compound(COMPOUND_SCALE, 3)[10..]);
        let glyphs = [
            simple.clone(),
            first,
            compound(0, 4),
            simple.clone(),
            simple,
        ];
        let tables = glyphs_font(&glyphs);
        assert_eq!(resolve(&[1], &tables), Ok(BTreeSet::from([1, 2, 3, 4])));
    }

    #[test]
    fn resolve_ends_a_cycle() {
        let own = glyphs_font(&[compound(0, 0)]);
        assert_eq!(resolve(&[], &own), Ok(BTreeSet::from([0])));
        let pair = glyphs_font(&[vec![0; 10], compound(0, 2), compound(0, 1)]);
        assert_eq!(resolve(&[1], &pair), Ok(BTreeSet::from([1, 2])));
    }

    /// `TestResolveCompoundGlyphRejectsMalformedRecords`.
    #[test]
    fn resolve_rejects_malformed_records() {
        let tables = glyphs_font(&[compound(0, 1), vec![0; 10]]);
        let info = glyph_table_info(&tables).expect("glyph tables");
        let mut truncated = compound(COMPOUND_ARG_WORDS, 1);
        truncated.truncate(14);
        let mut unterminated = compound(COMPOUND_INSTRUCTIONS, 1);
        unterminated.truncate(16);
        let cases = [
            (vec![0; 9], "glyph header"),
            (compound(0, 1)[..10].to_vec(), "need 4 bytes"),
            (truncated, "record length"),
            (
                compound(COMPOUND_SCALE | COMPOUND_XY_SCALE, 1),
                "conflicting transform",
            ),
            (
                compound(COMPOUND_INSTRUCTIONS | COMPOUND_MORE_COMPONENTS, 1),
                "before final component",
            ),
            (compound(0, 2), "glyph ID 2"),
            (unterminated, "missing length"),
        ];
        let never = AtomicBool::new(false);
        for (bb, want) in cases {
            let mut used = BTreeSet::new();
            let r = resolve_compound_glyph(0, &bb, &mut used, &info, 0, &never);
            invalid_with(r, want);
        }
        let ok = compound(0, 1);
        let depth = MAX_COMPOUND_GLYPH_DEPTH;
        let r = resolve_compound_glyph(0, &ok, &mut BTreeSet::new(), &info, depth, &never);
        invalid_with(r, "nesting exceeds");
    }

    #[test]
    fn compound_depth_is_capped() {
        let chain = |composites: u16| {
            let mut glyphs: Vec<_> = (0..composites).map(|i| compound(0, i + 1)).collect();
            glyphs.push(vec![0; 10]);
            run(&font_of(glyphs_font(&glyphs)), &[])
        };
        assert!(chain(64).is_ok());
        invalid_with(chain(65), "nesting exceeds 64");
    }

    /// `TestSortedUsedGlyphIDsIncludesZeroOnce`.
    #[test]
    fn sorted_ids_include_zero_once() {
        let used = BTreeSet::from([0, 2, 5]);
        assert_eq!(sorted_used_glyph_ids(&used), [0, 2, 5]);
        assert_eq!(sorted_used_glyph_ids(&BTreeSet::new()), [0]);
    }

    /// `TestEncodeGlyfOffsetChecksRepresentability`.
    #[test]
    fn encode_glyf_offset_checks_representability() {
        let max_short = u64::from(u16::MAX) * 2;
        let max_long = u64::from(u32::MAX);
        invalid_with(encode_glyf_offset(1, 0), "not 2-byte aligned");
        invalid_with(encode_glyf_offset(max_short + 2, 0), "exceeds uint16");
        invalid_with(encode_glyf_offset(max_long + 1, 1), "exceeds uint32");
        invalid_with(encode_glyf_offset(0, 2), "expected 0 or 1");
        assert!(encode_glyf_offset(max_short, 0).is_ok());
        assert!(encode_glyf_offset(max_long, 1).is_ok());
    }

    /// `TestNextGlyfOffsetChecksAlignmentAndOverflow`, less the negative length.
    #[test]
    fn next_glyf_offset_checks_alignment_and_overflow() {
        invalid_with(next_glyf_offset(0, 1, 0), "not 2-byte aligned");
        let max_short = u64::from(u16::MAX) * 2;
        invalid_with(next_glyf_offset(max_short, 2, 0), "exceeds uint16");
        invalid_with(next_glyf_offset(u64::MAX, 1, 1), "overflows uint64");
    }

    /// `TestRebuiltTableDataPreservesLogicalAndPaddedLengths`.
    #[test]
    fn rebuilt_table_keeps_logical_and_padded_lengths() {
        let mut tables = Tables::from([(b"glyf".to_vec(), table_for(&[]))]);
        assert_eq!(set_table_data(&mut tables, "glyf", vec![1, 2, 3]), Ok(()));
        let t = &tables[b"glyf".as_slice()];
        assert_eq!((t.size, t.padded), (3, 4));
        assert_eq!(t.data, [1, 2, 3, 0]);
    }

    /// `TestGlyfAndLocaRebuildsLongOffsets`.
    #[test]
    fn glyf_and_loca_rebuilds_long_offsets() {
        let loca = [0u32, 0, 10].map(u32::to_be_bytes).concat();
        let mut tables = glyph_tables(2, 1, &loca, &[0; 10]);
        let mut held = Mem::with_max(1000).hold();
        let used = BTreeSet::from([1]);
        let never = AtomicBool::new(false);
        let r = glyf_and_loca(&mut tables, used, &mut held, &never);
        assert_eq!(r, Ok(()));
        assert_eq!(tables[b"loca".as_slice()].data[8..], 10u32.to_be_bytes());
        assert_eq!(tables[b"glyf".as_slice()].size, 10);
    }

    /// Glyphs may share bytes, so the rebuilt `glyf` can outgrow the input: the ledger holds it.
    #[test]
    fn subset_is_charged_to_the_ledger() {
        let font = font_of(glyphs_font(&[vec![0; 10]]));
        let never = AtomicBool::new(false);
        let none = BTreeSet::new();
        let r = subset(&font, &none, &Mem::with_max(64), &never);
        assert!(matches!(
            r.err().as_ref().map(Error::root),
            Some(Error::Alloc { .. })
        ));
        let mem = Mem::with_max(1 << 20);
        let out = subset(&font, &none, &mem, &never).expect("subsets");
        assert_eq!(mem.used(), out.len() as u64);
        drop(out);
        assert_eq!(mem.used(), 0);
    }

    #[test]
    fn subset_honours_cancel() {
        let cancelled = AtomicBool::new(true);
        let r = subset(&[], &BTreeSet::new(), &Mem::with_max(100), &cancelled);
        assert_eq!(r.err(), Some(Error::Cancelled));
    }

    /// `TestSubsetGuardsAndPreservesPhaseErrors`, less the name and read cases, and
    /// `TestSubsetPreservesMalformedGlyphErrorChain`.
    #[test]
    fn subset_preserves_phase_errors() {
        invalid_with(run(&[0, 1], &[]), "parse header");
        invalid_with(run(&[0; 12], &[]), "parse header");
        invalid_with(run(&header(1), &[]), "parse tables");
        assert!(run(&font_of(glyphs_font(&[Vec::new()])), &[]).is_ok());

        let bad = font_of(glyph_tables(1, 0, &short_loca(&[0, 2]), &[0, 0]));
        for ctx in ["subset glyphs", "resolve compound glyphs", "glyph header"] {
            invalid_with(run(&bad, &[]), ctx);
        }
    }

    #[test]
    fn subset_keeps_components_and_drops_the_rest() {
        let mut other = vec![0; 10];
        other[9] = 7;
        let glyphs = [Vec::new(), compound(0, 3), other.clone(), other];
        let font = font_of(glyphs_font(&glyphs));
        let out = run(&font, &[1]).expect("subsets");
        let got = glyphs_of(&out);
        assert_eq!(got[1], glyphs[1]);
        assert_eq!(got[3], glyphs[3]);
        assert!(got[0].is_empty() && got[2].is_empty());
    }

    #[test]
    fn subset_roboto() {
        let (light, file) = roboto().expect("Roboto installs");
        let used: Vec<u16> = "Hello"
            .chars()
            .map(|c| light.chars[&u32::from(c)])
            .collect();
        let out = run(file, &used).expect("subsets");
        assert!(out.len() < file.len());
        let (before, after) = (glyphs_of(file), glyphs_of(&out));
        assert_eq!(after.len(), before.len());
        for gid in used {
            let gid = usize::from(gid);
            assert_eq!(after[gid], before[gid], "glyph {gid}");
        }
        assert_eq!(run(&out, &[]).map(|b| b.len() <= out.len()), Ok(true));
    }
}
