//! TrueType parsing and the install normalisation (Go: pkg/font/install.go, the `ttf` and
//! `table` types, the table readers and the eight parsers, `headerAndTables`, `parse`,
//! `light`, `installTrueTypeRep` and `createTTF`).
//!
//! The input is a byte slice, so Go's `io.ReaderAt` and `bytes.Reader` are the slice itself. A
//! table tag is a byte string, as in Go (a `string` of any four bytes); the tables are kept in a
//! `BTreeMap`, whose order is the `sort.Strings` order Go sorts the tags in. Every size and offset
//! read from the font is range-checked before it indexes, and the caps are constants.

use super::metrics::TTFLight;
use super::{MAX_FONT_FILE_SIZE, MAX_FONT_TABLE_COUNT, MAX_FONT_TABLE_SIZE, bad_data, wrap};
use crate::error::Error;
use std::collections::{BTreeMap, BTreeSet};

const SFNT_VERSION_TRUE_TYPE: &[u8] = b"\x00\x01\x00\x00";
const SFNT_VERSION_TRUE_TYPE_APPLE: &[u8] = b"true";
const SFNT_VERSION_CFF: &[u8] = b"OTTO";
const HEAD_MAGIC_NUMBER: u32 = 0x5F0F3CF5;

/// The tables `installTrueTypeRep` parses, in order.
const PARSE_ORDER: [&str; 8] = [
    "head", "OS/2", "post", "name", "hhea", "maxp", "hmtx", "cmap",
];

/// A font, as parsed from its tables (Go `ttf`).
#[derive(Default)]
pub(super) struct Ttf {
    pub(super) postscript_name: String,
    pub(super) protected: bool,
    pub(super) units_per_em: i32,
    pub(super) ascent: i32,
    pub(super) descent: i32,
    pub(super) cap_height: i32,
    pub(super) first_char: u16,
    pub(super) last_char: u16,
    pub(super) unicode_range: [u32; 4],
    pub(super) ll_x: f64,
    pub(super) ll_y: f64,
    pub(super) ur_x: f64,
    pub(super) ur_y: f64,
    pub(super) italic_angle: f64,
    pub(super) fixed_pitch: bool,
    pub(super) bold: bool,
    pub(super) hor_metrics_count: i32,
    pub(super) glyph_count: i32,
    pub(super) glyph_widths: Vec<i32>,
    pub(super) chars: BTreeMap<u32, u16>,
    pub(super) to_unicode: BTreeMap<u16, u32>,
    pub(super) planes: BTreeMap<i32, bool>,
    pub(super) font_file: Vec<u8>,
}

impl Ttf {
    /// `toPDFGlyphSpace`.
    fn to_pdf_glyph_space(&self, i: i32) -> i32 {
        let Some(scaled) = i.checked_mul(1000) else {
            return 0;
        };
        scaled.checked_div(self.units_per_em).unwrap_or(0)
    }

    /// `requireUnitsPerEm`.
    fn require_units_per_em(&self, tag: &str) -> Result<(), Error> {
        if self.units_per_em <= 0 {
            return fail!("{tag} table: missing unitsPerEm");
        }
        Ok(())
    }

    /// `light`: the metrics without the font file.
    pub(super) fn light(&self) -> TTFLight {
        TTFLight {
            postscript_name: self.postscript_name.clone(),
            protected: self.protected,
            units_per_em: self.units_per_em,
            ascent: self.ascent,
            descent: self.descent,
            cap_height: self.cap_height,
            first_char: self.first_char,
            last_char: self.last_char,
            unicode_range: self.unicode_range,
            ll_x: self.ll_x,
            ll_y: self.ll_y,
            ur_x: self.ur_x,
            ur_y: self.ur_y,
            italic_angle: self.italic_angle,
            fixed_pitch: self.fixed_pitch,
            bold: self.bold,
            hor_metrics_count: self.hor_metrics_count,
            glyph_count: self.glyph_count,
            glyph_widths: self.glyph_widths.clone(),
            chars: self.chars.clone(),
            to_unicode: self.to_unicode.clone(),
            planes: self.planes.clone(),
        }
    }
}

/// One table as read: the directory fields and the bytes, padded to four (Go `table`).
pub(super) struct Table {
    pub(super) chksum: u32,
    /// Set by `createTTF` and the subsetter's table copy, as in Go.
    #[allow(dead_code)]
    pub(super) off: u32,
    pub(super) size: u32,
    pub(super) padded: u32,
    pub(super) data: Vec<u8>,
}

impl Table {
    pub(super) fn view(&self) -> Tbl<'_> {
        Tbl {
            size: self.size,
            data: &self.data,
        }
    }
}

/// The tables of a font, by tag.
pub(super) type Tables = BTreeMap<Vec<u8>, Table>;

/// A table's bytes with its logical size: what the parsers read (Go passes a `table` by value, a
/// cmap subtable shares the bytes of its cmap table).
#[derive(Clone, Copy)]
pub(super) struct Tbl<'a> {
    pub(super) size: u32,
    pub(super) data: &'a [u8],
}

/// `N` big-endian bytes at `off`, or zeros past the end. Every caller has checked the size first
/// (Go would panic on a read past the end), so the zeros are not reachable.
fn be<const N: usize>(data: &[u8], off: usize) -> [u8; N] {
    let end = off.checked_add(N);
    let bytes = end.and_then(|end| data.get(off..end));
    bytes.and_then(|b| b.try_into().ok()).unwrap_or([0; N])
}

fn u16_at(data: &[u8], off: usize) -> u16 {
    u16::from_be_bytes(be(data, off))
}

fn u32_at(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(be(data, off))
}

/// `data[off..off + n]`, or `None` past the end (`io.ReaderAt.ReadAt`).
fn read_at(data: &[u8], off: i64, n: usize) -> Option<&[u8]> {
    let start = usize::try_from(off).ok()?;
    data.get(start..start.checked_add(n)?)
}

/// `n` zero bytes, or `Error::OutOfMemory`.
fn alloc_zeroed(n: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)?;
    v.resize(n, 0);
    Ok(v)
}

/// A copy of `src`, or `Error::OutOfMemory`.
pub(super) fn copy_bytes(src: &[u8]) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(src.len())?;
    v.extend_from_slice(src);
    Ok(v)
}

/// Writes `src` at `off` when it fits: the callers' offsets are checked before.
fn put(bb: &mut [u8], off: usize, src: &[u8]) {
    let end = off.checked_add(src.len());
    if let Some(dst) = end.and_then(|end| bb.get_mut(off..end)) {
        dst.copy_from_slice(src);
    }
}

pub(super) fn tag_str(tag: &[u8]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

/// Go's `%q` of a byte string.
// ponytail: non-ASCII is escaped byte by byte; Go prints printable Unicode literally.
pub(super) fn go_quote(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for &b in bytes {
        match b {
            b'"' | b'\\' => out.extend(['\\', char::from(b)]),
            0x20..=0x7E => out.push(char::from(b)),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x09 => out.push_str("\\t"),
            0x0A => out.push_str("\\n"),
            0x0B => out.push_str("\\v"),
            0x0C => out.push_str("\\f"),
            0x0D => out.push_str("\\r"),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push('"');
    out
}

impl<'a> Tbl<'a> {
    fn uint16(self, off: usize) -> u16 {
        u16_at(self.data, off)
    }

    fn int16(self, off: usize) -> i16 {
        self.uint16(off) as i16
    }

    fn uint32(self, off: usize) -> u32 {
        u32_at(self.data, off)
    }

    fn fixed32(self, off: usize) -> f64 {
        f64::from(self.uint32(off) as i32) / 65536.0
    }

    fn logical_length(self, tag: &str) -> Result<usize, Error> {
        let (size, len) = (self.size as usize, self.data.len());
        if size > len {
            return fail!("{tag} table: size {size} exceeds data length {len}");
        }
        Ok(size)
    }

    pub(super) fn require_size(self, tag: &str, size: usize) -> Result<(), Error> {
        let length = self.logical_length(tag)?;
        if length < size {
            return fail!("{tag} table: expected at least {size} bytes, got {length}");
        }
        Ok(())
    }

    pub(super) fn slice(self, tag: &str, off: usize, size: usize) -> Result<&'a [u8], Error> {
        let length = self.logical_length(tag)?;
        if size <= length && off <= length - size {
            return Ok(&self.data[off..off + size]);
        }
        let end = off.saturating_add(size);
        fail!("{tag} table: range {off}..{end} exceeds length {length}")
    }

    pub(super) fn parse_font_header_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("head", 44)?;
        let magic = self.uint32(12);
        if magic != HEAD_MAGIC_NUMBER {
            return fail!("head table: wrong magic number {magic:#x}");
        }
        let units_per_em = self.uint16(18);
        if units_per_em == 0 {
            return bad_data("head table: unitsPerEm must be greater than zero");
        }
        fd.units_per_em = i32::from(units_per_em);
        fd.ll_x = f64::from(fd.to_pdf_glyph_space(i32::from(self.int16(36))));
        fd.ll_y = f64::from(fd.to_pdf_glyph_space(i32::from(self.int16(38))));
        fd.ur_x = f64::from(fd.to_pdf_glyph_space(i32::from(self.int16(40))));
        fd.ur_y = f64::from(fd.to_pdf_glyph_space(i32::from(self.int16(42))));
        Ok(())
    }

    pub(super) fn parse_post_script_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("post", 16)?;
        fd.italic_angle = self.fixed32(4);
        fd.fixed_pitch = self.uint32(12) != 0;
        Ok(())
    }

    pub(super) fn parse_windows_metrics_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("OS/2", 72)?;
        fd.require_units_per_em("OS/2")?;
        let version = self.uint16(0);
        if version >= 2 {
            self.require_size("OS/2", 90)?;
        }
        fd.protected = self.uint16(8) & 2 > 0;
        for i in 0..4 {
            fd.unicode_range[i] = self.uint32(42 + 4 * i);
        }
        fd.ascent = fd.to_pdf_glyph_space(i32::from(self.int16(68)));
        fd.descent = fd.to_pdf_glyph_space(i32::from(self.int16(70)));
        if version >= 2 {
            fd.cap_height = fd.to_pdf_glyph_space(i32::from(self.int16(88)));
        } else {
            fd.cap_height = fd.ascent;
        }
        // Bit 5 is BOLD (bit 6 is REGULAR).
        fd.bold = self.uint16(62) & 0x20 != 0;
        fd.first_char = self.uint16(64);
        fd.last_char = self.uint16(66);
        Ok(())
    }

    pub(super) fn parse_naming_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("name", 6)?;
        let count = usize::from(self.uint16(2));
        let string_offset = usize::from(self.uint16(4));
        let base_off = 6;
        let need = base_off + count * 12;
        wrap(self.require_size("name", need), "name records")?;
        for i in 0..count {
            let rec = base_off + i * 12;
            let (pf, enc) = (self.uint16(rec), self.uint16(rec + 2));
            let lang = self.uint16(rec + 4);
            let length = usize::from(self.uint16(rec + 8));
            let off = usize::from(self.uint16(rec + 10));
            if self.uint16(rec + 6) != 6 {
                continue;
            }
            let s = match self.slice("name", string_offset + off, length) {
                Ok(s) => s,
                Err(e) => return Err(e.context(format!("PostScript name record {i}"))),
            };
            if pf == 3 && enc == 1 && lang == 0x0409 {
                if !s.len().is_multiple_of(2) {
                    let n = s.len();
                    return fail!(
                        "name table: PostScript name record {i} has odd UTF-16 length {n}"
                    );
                }
                fd.postscript_name = utf16_be_to_string(s);
                return Ok(());
            }
            if pf == 1 && enc == 0 && lang == 0 {
                fd.postscript_name = String::from_utf8_lossy(s).into_owned();
                return Ok(());
            }
        }
        bad_data("name table: unable to identify PostScript name")
    }

    pub(super) fn parse_horizontal_header_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("hhea", 36)?;
        fd.require_units_per_em("hhea")?;
        if fd.ascent == 0 {
            fd.ascent = fd.to_pdf_glyph_space(i32::from(self.int16(4)));
        }
        if fd.descent == 0 {
            fd.descent = fd.to_pdf_glyph_space(i32::from(self.int16(6)));
        }
        let num_of_long_hor_metrics = self.uint16(34);
        if num_of_long_hor_metrics == 0 {
            return bad_data("hhea table: numOfLongHorMetrics must be greater than zero");
        }
        fd.hor_metrics_count = i32::from(num_of_long_hor_metrics);
        Ok(())
    }

    pub(super) fn parse_maximum_profile(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("maxp", 6)?;
        let num_glyphs = self.uint16(4);
        if num_glyphs == 0 {
            return bad_data("maxp table: numGlyphs must be greater than zero");
        }
        fd.glyph_count = i32::from(num_glyphs);
        Ok(())
    }

    pub(super) fn parse_horizontal_metrics_table(self, fd: &mut Ttf) -> Result<(), Error> {
        fd.require_units_per_em("hmtx")?;
        if fd.glyph_count <= 0 {
            return bad_data("hmtx table: missing glyph count");
        }
        let (hor, count) = (fd.hor_metrics_count, fd.glyph_count);
        if hor <= 0 || hor > count {
            return fail!("hmtx table: horizontal metrics count {hor} outside 1..{count}");
        }
        let (hor, count) = (hor as usize, count as usize);
        self.require_size("hmtx", hor * 4 + (count - hor) * 2)?;
        let mut widths = vec![0; count];
        for i in 0..hor {
            widths[i] = fd.to_pdf_glyph_space(i32::from(self.uint16(i * 4)));
        }
        let last = widths[hor - 1];
        for w in &mut widths[hor..] {
            *w = last;
        }
        fd.glyph_widths = widths;
        Ok(())
    }

    pub(super) fn parse_char_to_glyph_mapping_table(self, fd: &mut Ttf) -> Result<(), Error> {
        self.require_size("cmap", 4)?;
        fd.chars = BTreeMap::new();
        fd.to_unicode = BTreeMap::new();
        fd.planes = BTreeMap::new();
        let table_count = usize::from(self.uint16(2));
        let need = 4 + table_count * 8;
        wrap(self.require_size("cmap", need), "encoding records")?;
        let mut subtables = BTreeMap::new();
        for record in 0..table_count {
            if let Some((key, subtable)) = cmap_subtable(self, record)? {
                subtables.insert(key, subtable);
            }
        }
        // Platform, encoding and format, in Go's priority order.
        const PRIORITY: [(u16, u16, u16); 5] =
            [(0, 10, 12), (0, 4, 12), (3, 10, 12), (0, 3, 4), (3, 1, 4)];
        for key in PRIORITY {
            if let Some(t) = subtables.get(&key) {
                return if key.2 == 12 {
                    t.parse_cmap_format12(fd)
                } else {
                    t.parse_cmap_format4(fd)
                };
            }
        }
        bad_data("cmap table: unsupported encoding or format")
    }
}

/// `utf16BEToString`: unpaired surrogates become U+FFFD, as in Go.
fn utf16_be_to_string(bb: &[u8]) -> String {
    let units: Vec<u16> = bb.chunks_exact(2).map(|c| u16_at(c, 0)).collect();
    String::from_utf16_lossy(&units)
}

/// The offsets of a format 4 subtable (Go `cmapFormat4Layout`).
struct CMapFormat4Layout {
    seg_count: usize,
    end_off: usize,
    start_off: usize,
    delta_off: usize,
    range_off: usize,
}

fn prepare_cmap_format4(t: Tbl<'_>) -> Result<(Tbl<'_>, CMapFormat4Layout), Error> {
    let mut t = t;
    t.require_size("cmap format 4", 16)?;
    let format = t.uint16(0);
    if format != 4 {
        return fail!("cmap format 4: unexpected format {format}");
    }
    let declared = usize::from(t.uint16(2));
    if declared < 16 {
        return fail!("cmap format 4: invalid length {declared}");
    }
    t.require_size("cmap format 4", declared)?;
    t.size = declared as u32;
    let seg_count_x2 = t.uint16(6);
    if seg_count_x2 == 0 || !seg_count_x2.is_multiple_of(2) {
        return fail!("cmap format 4: invalid segCountX2 {seg_count_x2}");
    }
    let seg_count = usize::from(seg_count_x2 / 2);
    let end_off = 14;
    let start_off = end_off + 2 * seg_count + 2;
    let delta_off = start_off + 2 * seg_count;
    let range_off = delta_off + 2 * seg_count;
    let need = range_off + 2 * seg_count;
    wrap(t.require_size("cmap format 4", need), "segment arrays")?;
    let layout = CMapFormat4Layout {
        seg_count,
        end_off,
        start_off,
        delta_off,
        range_off,
    };
    Ok((t, layout))
}

fn cmap_format4_glyph(
    t: Tbl<'_>,
    layout: &CMapFormat4Layout,
    segment: usize,
    code: u32,
    index: usize,
) -> Result<u16, Error> {
    let id_delta = t.uint16(layout.delta_off + segment * 2);
    let id_range_off = usize::from(t.uint16(layout.range_off + segment * 2));
    if id_range_off == 0 {
        return Ok((code as u16).wrapping_add(id_delta));
    }
    let glyph_off = layout.range_off + segment * 2 + id_range_off + index * 2;
    if let Err(e) = t.slice("cmap format 4", glyph_off, 2) {
        let msg = format!("segment {segment} glyph for code point {code:#x}");
        return Err(e.context(msg));
    }
    let glyph_id = t.uint16(glyph_off);
    if glyph_id != 0 {
        return Ok(glyph_id.wrapping_add(id_delta));
    }
    Ok(glyph_id)
}

fn parse_cmap_format4_segment(
    t: Tbl<'_>,
    fd: &mut Ttf,
    layout: &CMapFormat4Layout,
    segment: usize,
) -> Result<(), Error> {
    let sc = t.uint16(layout.start_off + segment * 2);
    let ec = t.uint16(layout.end_off + segment * 2);
    let (start_code, end_code) = (u32::from(sc), u32::from(ec));
    if end_code < start_code {
        return fail!(
            "cmap format 4 segment {segment}: end code {end_code} precedes start code \
             {start_code}"
        );
    }
    if fd.first_char == 0 {
        fd.first_char = sc;
    }
    if fd.last_char == 0 {
        fd.last_char = ec;
    }
    let mut code = start_code;
    let mut index = 0;
    while code <= end_code && code != 0xFFFF {
        let glyph_id = cmap_format4_glyph(t, layout, segment, code, index)?;
        if glyph_id != 0 {
            if i32::from(glyph_id) >= fd.glyph_count {
                let count = fd.glyph_count;
                return fail!(
                    "cmap format 4: glyph ID {glyph_id} for code point {code:#x} exceeds \
                     glyph count {count}"
                );
            }
            fd.chars.insert(code, glyph_id);
            fd.to_unicode.insert(glyph_id, code);
        }
        code += 1;
        index += 1;
    }
    Ok(())
}

impl Tbl<'_> {
    pub(super) fn parse_cmap_format4(self, fd: &mut Ttf) -> Result<(), Error> {
        let (t, layout) = prepare_cmap_format4(self)?;
        fd.planes.insert(0, true);
        let mut prev_end_code = 0;
        for segment in 0..layout.seg_count {
            let start_code = t.uint16(layout.start_off + segment * 2);
            // Disjoint segments bound decoding to the 16-bit code space.
            if segment > 0 && start_code <= prev_end_code {
                return fail!(
                    "cmap format 4 segment {segment}: start code {start_code} does not follow \
                     end code {prev_end_code} of the previous segment"
                );
            }
            parse_cmap_format4_segment(t, fd, &layout, segment)?;
            prev_end_code = t.uint16(layout.end_off + segment * 2);
        }
        Ok(())
    }

    pub(super) fn parse_cmap_format12(self, fd: &mut Ttf) -> Result<(), Error> {
        let (t, num_groups) = prepare_cmap_format12(self)?;
        let mut prev_code = 0;
        for group in 0..num_groups {
            let (start_code, end_code, start_glyph_id) = cmap_format12_group(t, fd, group)?;
            // Disjoint groups bound decoding to the Unicode code space.
            if group > 0 && start_code <= prev_code {
                return fail!(
                    "cmap format 12 group {group}: start code {start_code:#x} does not follow \
                     end code {prev_code:#x} of the previous group"
                );
            }
            record_cmap_planes(&mut fd.planes, start_code, end_code, prev_code, group == 0);
            prev_code = end_code;
            add_cmap_format12_group(fd, start_code, end_code, start_glyph_id);
        }
        Ok(())
    }
}

fn prepare_cmap_format12(t: Tbl<'_>) -> Result<(Tbl<'_>, u32), Error> {
    let mut t = t;
    t.require_size("cmap format 12", 16)?;
    let format = t.uint16(0);
    if format != 12 {
        return fail!("cmap format 12: unexpected format {format}");
    }
    let declared = t.uint32(4);
    if declared < 16 {
        return fail!("cmap format 12: invalid length {declared}");
    }
    t.require_size("cmap format 12", declared as usize)?;
    t.size = declared;
    let num_groups = t.uint32(12);
    let required = 16 + u64::from(num_groups) * 12;
    if required > u64::from(declared) {
        return fail!(
            "cmap format 12: {num_groups} groups require {required} bytes, length is {declared}"
        );
    }
    Ok((t, num_groups))
}

fn cmap_format12_group(t: Tbl<'_>, fd: &Ttf, group: u32) -> Result<(u32, u32, u32), Error> {
    let base = 16 + group as usize * 12;
    let start_code = t.uint32(base);
    let end_code = t.uint32(base + 4);
    if end_code < start_code {
        return fail!(
            "cmap format 12 group {group}: end code {end_code:#x} precedes start code \
             {start_code:#x}"
        );
    }
    if end_code > 0x10FFFF {
        return fail!("cmap format 12 group {group}: end code {end_code:#x} exceeds Unicode");
    }
    let start_glyph_id = t.uint32(base + 8);
    let last_glyph_id = u64::from(start_glyph_id) + u64::from(end_code - start_code);
    let count = fd.glyph_count;
    if last_glyph_id > u64::from(u16::MAX) || last_glyph_id >= count as u64 {
        return fail!(
            "cmap format 12 group {group}: glyph range {start_glyph_id}..{last_glyph_id} \
             exceeds glyph count {count}"
        );
    }
    Ok((start_code, end_code, start_glyph_id))
}

fn record_cmap_planes(
    planes: &mut BTreeMap<i32, bool>,
    start_code: u32,
    end_code: u32,
    prev_code: u32,
    first: bool,
) {
    if first || start_code / 0x10000 != prev_code / 0x10000 {
        planes.insert((start_code / 0x10000) as i32, true);
    }
    if start_code / 0x10000 != end_code / 0x10000 {
        planes.insert((end_code / 0x10000) as i32, true);
    }
}

fn add_cmap_format12_group(fd: &mut Ttf, start_code: u32, end_code: u32, start_glyph_id: u32) {
    let mut glyph_id = start_glyph_id as u16;
    for code in start_code..=end_code {
        fd.chars.insert(code, glyph_id);
        fd.to_unicode.insert(glyph_id, code);
        glyph_id = glyph_id.wrapping_add(1);
    }
}

/// `cmapSubtable`: the key (platform, encoding, format) and bytes of the subtable of encoding
/// record `record`, or `None` for a format 14 (variation selector) subtable, which is skipped.
fn cmap_subtable(t: Tbl<'_>, record: usize) -> Result<Option<SubtableEntry<'_>>, Error> {
    let off = 4 + record * 8;
    let (platform, encoding) = (t.uint16(off), t.uint16(off + 2));
    let start = t.uint32(off + 4) as usize;
    let format_bytes = match t.slice("cmap", start, 2) {
        Ok(b) => b,
        Err(e) => return Err(e.context(format!("encoding record {record}"))),
    };
    let format = u16_at(format_bytes, 0);
    if format == 14 {
        return Ok(None);
    }
    let length = cmap_subtable_length(t, record, start, format)?;
    let bytes = match t.slice("cmap", start, length as usize) {
        Ok(b) => b,
        Err(e) => {
            let msg = format!("encoding record {record} format {format}");
            return Err(e.context(msg));
        }
    };
    let subtable = Tbl {
        size: length,
        data: bytes,
    };
    Ok(Some(((platform, encoding, format), subtable)))
}

/// A cmap subtable and its (platform, encoding, format) key.
type SubtableEntry<'a> = ((u16, u16, u16), Tbl<'a>);

fn cmap_subtable_length(
    t: Tbl<'_>,
    record: usize,
    start: usize,
    format: u16,
) -> Result<u32, Error> {
    let wide = format >= 8;
    let (field_size, length_off) = if wide { (4, start + 4) } else { (2, start + 2) };
    let bytes = match t.slice("cmap", length_off, field_size) {
        Ok(b) => b,
        Err(e) => {
            let msg = format!("encoding record {record} format {format} length");
            return Err(e.context(msg));
        }
    };
    if wide {
        Ok(u32_at(bytes, 0))
    } else {
        Ok(u32::from(u16_at(bytes, 0)))
    }
}

/// `calcTableChecksum`: the sum of the big-endian words of `b`, without the checksum adjustment
/// of `head` (word 2). Every caller passes padded data (Go panics on a
/// partial last word); a partial last word would count as zero.
pub(super) fn calc_table_checksum(tag: &[u8], b: &[u8]) -> u32 {
    let mut sum = 0u32;
    for i in 0..b.len().div_ceil(4) {
        if tag == b"head" && i == 2 {
            continue;
        }
        sum = sum.wrapping_add(u32_at(b, i * 4));
    }
    sum
}

/// `getNext32BitAlignedLength`.
fn next_32_bit_aligned_length(i: u32) -> Result<u32, Error> {
    let n = (u64::from(i) + 3) & !3;
    match u32::try_from(n) {
        Ok(n) => Ok(n),
        Err(_) => fail!("length {i} exceeds uint32"),
    }
}

/// `readFontHeader`: the 12-byte header at `base_off` and the table count. `size` is the size of
/// the font; a header that `data` does not hold is an error.
pub(super) fn read_font_header(
    data: &[u8],
    base_off: i64,
    size: i64,
) -> Result<(Vec<u8>, usize), Error> {
    if size > MAX_FONT_FILE_SIZE as i64 {
        return fail!("font size {size} exceeds limit {MAX_FONT_FILE_SIZE}");
    }
    if base_off < 0 || base_off > size.saturating_sub(12) {
        return fail!("header: invalid offset {base_off} for size {size}");
    }
    let Some(header) = read_at(data, base_off, 12) else {
        return fail!("header at offset {base_off}: read: unexpected EOF");
    };
    let version = &header[..4];
    if version == SFNT_VERSION_CFF {
        let msg = "unsupported font format: OpenType CFF";
        return Err(Error::Corrupt(msg.into()));
    }
    if version != SFNT_VERSION_TRUE_TYPE && version != SFNT_VERSION_TRUE_TYPE_APPLE {
        let version = go_quote(version);
        return fail!("unrecognized font format {version}");
    }
    let table_count = usize::from(u16_at(header, 4));
    if table_count == 0 || table_count > MAX_FONT_TABLE_COUNT {
        return fail!("font table count {table_count} outside 1..{MAX_FONT_TABLE_COUNT}");
    }
    Ok((copy_bytes(header)?, table_count))
}

/// `readTableDirectory`: the `c` 16-byte directory entries after the header.
pub(super) fn read_table_directory(
    data: &[u8],
    base_off: i64,
    size: i64,
    c: usize,
) -> Result<&[u8], Error> {
    let dir_size = c as i64 * 16;
    let dir_off = base_off.saturating_add(12);
    if dir_off > size.saturating_sub(dir_size) {
        return fail!(
            "table directory at offset {dir_off}: size {dir_size} exceeds font size {size}"
        );
    }
    match read_at(data, dir_off, c * 16) {
        Some(b) => Ok(b),
        None => fail!("table directory at offset {dir_off}: read: unexpected EOF"),
    }
}

/// `readFontTable`: the table of one directory entry `b`, with its checksum corrected.
fn read_font_table(data: &[u8], size: i64, b: &[u8]) -> Result<(Vec<u8>, Table), Error> {
    if b.len() != 16 {
        let n = b.len();
        return fail!("table directory entry: expected 16 bytes, got {n}");
    }
    let tag = tag_str(&b[..4]);
    let (o, l) = (u32_at(b, 8), u32_at(b, 12));
    if l > MAX_FONT_TABLE_SIZE {
        return fail!("table {tag}: size {l} exceeds limit {MAX_FONT_TABLE_SIZE}");
    }
    let ll = wrap(next_32_bit_aligned_length(l), "align size")?;
    if i64::from(o) > size.saturating_sub(i64::from(ll)) {
        return fail!("table {tag} at offset {o}: size {ll} exceeds font size {size}");
    }
    let Some(src) = read_at(data, i64::from(o), ll as usize) else {
        return fail!("table {tag} at offset {o}: read: unexpected EOF");
    };
    let table_data = copy_bytes(src)?;
    let sum = calc_table_checksum(&b[..4], &table_data);
    let table = Table {
        chksum: sum,
        off: o,
        size: l,
        padded: ll,
        data: table_data,
    };
    Ok((b[..4].to_vec(), table))
}

/// `validateTableDirectory`: no duplicate tag, no table over the cap or outside the font, and the
/// tables together within the file cap.
pub(super) fn validate_table_directory(
    b: &[u8],
    font_size: i64,
    table_count: usize,
) -> Result<(), Error> {
    if b.len() != table_count * 16 {
        let n = b.len();
        let want = table_count * 16;
        return fail!("table directory: expected {want} bytes, got {n}");
    }
    let mut tags = BTreeSet::new();
    let mut total_size = 0u64;
    for entry in b.chunks_exact(16) {
        let tag = &entry[..4];
        if !tags.insert(tag) {
            let tag = go_quote(tag);
            return fail!("duplicate table tag {tag}");
        }
        let (offset, size) = (u32_at(entry, 8), u32_at(entry, 12));
        let tag = tag_str(tag);
        if size > MAX_FONT_TABLE_SIZE {
            return fail!("table {tag}: size {size} exceeds limit {MAX_FONT_TABLE_SIZE}");
        }
        let padded = wrap(next_32_bit_aligned_length(size), "align size")?;
        if u64::from(offset) + u64::from(padded) > font_size as u64 {
            return fail!(
                "table {tag} at offset {offset}: size {padded} exceeds font size {font_size}"
            );
        }
        total_size += u64::from(padded);
        if total_size > MAX_FONT_FILE_SIZE {
            return fail!("font table data size {total_size} exceeds limit {MAX_FONT_FILE_SIZE}");
        }
    }
    Ok(())
}

/// `headerAndTables`: the header and the tables of the font at `base_off` of `data`, `size`
/// bytes long.
pub(super) fn header_and_tables(
    data: &[u8],
    base_off: i64,
    size: i64,
) -> Result<(Vec<u8>, Tables), Error> {
    let (header, c) = read_font_header(data, base_off, size)?;
    let b = read_table_directory(data, base_off, size, c)?;
    validate_table_directory(b, size, c)?;
    let mut tables = Tables::new();
    for entry in b.chunks_exact(16) {
        let (tag, t) = read_font_table(data, size, entry)?;
        tables.insert(tag, t);
    }
    Ok((header, tables))
}

/// `utf16`-free table dispatch: `parse`.
pub(super) fn parse(tags: &Tables, tag: &str, fd: &mut Ttf) -> Result<(), Error> {
    let Some(t) = tags.get(tag.as_bytes()) else {
        // OS/2 is optional for True Type fonts.
        if tag == "OS/2" {
            return Ok(());
        }
        return fail!("missing {tag} table");
    };
    let t = t.view();
    match tag {
        "head" => t.parse_font_header_table(fd),
        "OS/2" => t.parse_windows_metrics_table(fd),
        "post" => t.parse_post_script_table(fd),
        "name" => t.parse_naming_table(fd),
        "hhea" => t.parse_horizontal_header_table(fd),
        "maxp" => t.parse_maximum_profile(fd),
        "hmtx" => t.parse_horizontal_metrics_table(fd),
        "cmap" => t.parse_char_to_glyph_mapping_table(fd),
        _ => fail!("unsupported table parser {tag:?}"),
    }
}

/// `validateSFNTHeader`.
pub(super) fn validate_sfnt_header(header: &[u8]) -> Result<(), Error> {
    if header.len() != 12 {
        let n = header.len();
        return fail!("font header: expected 12 bytes, got {n}");
    }
    let version = &header[..4];
    if version != SFNT_VERSION_TRUE_TYPE && version != SFNT_VERSION_TRUE_TYPE_APPLE {
        let version = go_quote(version);
        return fail!("font header: unsupported version {version}");
    }
    Ok(())
}

/// `validateTTFTable`: the padded size of `t`.
fn validate_ttf_table(tag: &[u8], t: &Table) -> Result<u32, Error> {
    if tag.len() != 4 {
        let tag = tag_str(tag);
        return fail!("table tag {tag:?}: expected 4 bytes");
    }
    let tag = tag_str(tag);
    if t.size > MAX_FONT_TABLE_SIZE {
        let size = t.size;
        return fail!("table {tag}: size {size} exceeds limit {MAX_FONT_TABLE_SIZE}");
    }
    let padded = wrap(next_32_bit_aligned_length(t.size), "align size")?;
    if t.padded != padded {
        let got = t.padded;
        return fail!("table {tag}: padded size {got}, expected {padded}");
    }
    if t.data.len() != t.padded as usize {
        let len = t.data.len();
        return fail!("table {tag}: data length {len}, expected {}", t.padded);
    }
    Ok(padded)
}

/// `nextTTFOffset`.
fn next_ttf_offset(offset: u64, size: u32) -> Result<u64, Error> {
    match offset.checked_add(u64::from(size)) {
        Some(next) if next <= u64::from(u32::MAX) => Ok(next),
        _ => fail!("output offset {offset} plus size {size} exceeds uint32"),
    }
}

/// The checksum and offset of one table of the output (Go `ttfOutputTable`, less the table).
type OutputTable = (u32, u32);

/// `prepareTTFOutput`: the checksum and offset of each table in tag order, and the size of the
/// output. `loca` and `glyf` get a recomputed checksum.
fn prepare_ttf_output(header: &[u8], tables: &Tables) -> Result<(Vec<OutputTable>, usize), Error> {
    validate_sfnt_header(header)?;
    if tables.is_empty() {
        return bad_data("font tables: missing tables");
    }
    let n = tables.len();
    if n > MAX_FONT_TABLE_COUNT {
        return fail!("font table count {n} exceeds limit {MAX_FONT_TABLE_COUNT}");
    }
    let got = usize::from(u16_at(header, 4));
    if got != n {
        return fail!("font header: table count {got}, expected {n}");
    }
    let mut offset = header.len() as u64 + n as u64 * 16;
    let mut out = Vec::with_capacity(n);
    for (tag, t) in tables {
        let padded = validate_ttf_table(tag, t)?;
        let mut checksum = t.chksum;
        if tag == b"loca" || tag == b"glyf" {
            checksum = calc_table_checksum(tag, &t.data);
        }
        out.push((checksum, offset as u32));
        let msg = format!("table {}: output range", tag_str(tag));
        offset = next_ttf_offset(offset, padded).map_err(|e| e.context(msg))?;
    }
    if offset > MAX_FONT_FILE_SIZE {
        return fail!("font output size {offset} exceeds limit {MAX_FONT_FILE_SIZE}");
    }
    Ok((out, offset as usize))
}

/// `createTTF`: the font file of `header` and `tables`, with the tables in tag order, each padded
/// to four bytes. On success the tables get their new offset (and, for `loca` and `glyf`, the
/// recomputed checksum); on an error they are unchanged.
pub(super) fn create_ttf(header: &[u8], tables: &mut Tables) -> Result<Vec<u8>, Error> {
    let (output, size) = prepare_ttf_output(header, tables)?;
    let mut bb = alloc_zeroed(size)?;
    put(&mut bb, 0, header);
    let mut dir_offset = header.len();
    for ((tag, t), &(checksum, offset)) in tables.iter().zip(&output) {
        put(&mut bb, dir_offset, tag);
        put(&mut bb, dir_offset + 4, &checksum.to_be_bytes());
        put(&mut bb, dir_offset + 8, &offset.to_be_bytes());
        put(&mut bb, dir_offset + 12, &t.size.to_be_bytes());
        put(&mut bb, offset as usize, &t.data);
        dir_offset += 16;
    }
    for (t, &(checksum, offset)) in tables.values_mut().zip(&output) {
        t.off = offset;
        t.chksum = checksum;
    }
    Ok(bb)
}

/// `installTrueTypeRep` without the sanitising, the log and the gob: parses the eight tables,
/// then builds the normalised font file.
pub(super) fn install_true_type_rep(header: &[u8], tables: &mut Tables) -> Result<Ttf, Error> {
    let mut fd = Ttf::default();
    for tag in PARSE_ORDER {
        if let Err(e) = parse(tables, tag, &mut fd) {
            return Err(e.context(format!("parse {tag} table")));
        }
    }
    fd.font_file = wrap(create_ttf(header, tables), "create embedded font")?;
    Ok(fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(mut bb: Vec<u8>) -> Vec<u8> {
        while !bb.len().is_multiple_of(4) {
            bb.push(0);
        }
        bb
    }

    /// `tableForTestData`: `data` padded to four, with its logical size.
    fn table_for(data: &[u8]) -> Table {
        let padded = pad(data.to_vec());
        Table {
            chksum: 0,
            off: 0,
            size: data.len() as u32,
            padded: padded.len() as u32,
            data: padded,
        }
    }

    /// A table of `size` zero bytes.
    fn valid_table(size: usize) -> Table {
        table_for(&vec![0; size])
    }

    fn header(table_count: u16) -> Vec<u8> {
        let mut h = b"\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();
        h[4..6].copy_from_slice(&table_count.to_be_bytes());
        h
    }

    /// `r` failed with invalid font data whose message has `ctx`.
    fn invalid_with(r: Result<(), Error>, ctx: &str) {
        let msg = r.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(msg.contains(ctx), "want {ctx:?}, got {msg:?}");
        assert!(msg.ends_with("invalid font data"), "{msg:?}");
    }

    fn put16(b: &mut [u8], off: usize, v: u16) {
        put(b, off, &v.to_be_bytes());
    }

    fn put32(b: &mut [u8], off: usize, v: u32) {
        put(b, off, &v.to_be_bytes());
    }

    /// The table `tag` (the test has put it there).
    fn tbl<'a>(tables: &'a Tables, tag: &str) -> &'a Table {
        &tables[tag.as_bytes()]
    }

    fn tables_of(tag: &str, t: Table) -> Tables {
        Tables::from([(tag.as_bytes().to_vec(), t)])
    }

    /// `parse` on a font whose only table is `t`, under `tag`.
    fn run(tag: &str, t: Table, fd: &mut Ttf) -> Result<(), Error> {
        parse(&tables_of(tag, t), tag, fd)
    }

    /// `cmapTestFont`.
    fn cmap_font(glyph_count: i32) -> Ttf {
        Ttf {
            glyph_count,
            ..Ttf::default()
        }
    }

    fn view(bb: &[u8]) -> Tbl<'_> {
        Tbl {
            size: bb.len() as u32,
            data: bb,
        }
    }

    /// `TestParseWindowsMetricsBold`: BOLD is fsSelection bit 5, whatever the other flags and the
    /// weight class say.
    #[test]
    fn windows_metrics_bold() {
        let flags_bold = [
            (0, false),
            (0x20, true),
            (0x40, false),
            (0x01, false),
            (0x21, true),
            (0x1e, false),
            (0x3e, true),
        ];
        for version in 0..=5u16 {
            for (flags, bold) in flags_bold {
                let mut data = [0; 100];
                put16(&mut data, 0, version);
                put16(&mut data, 4, 700);
                put16(&mut data, 62, flags);
                let mut fd = Ttf {
                    units_per_em: 1000,
                    bold: !bold,
                    ..Ttf::default()
                };
                let table = table_for(&data);
                assert_eq!(table.view().parse_windows_metrics_table(&mut fd), Ok(()));
                assert_eq!(fd.bold, bold, "version {version} flags {flags:#x}");
            }
        }
    }

    /// `TestCMapFormat4SegmentOrder`: overlapping or repeated segments are refused.
    #[test]
    fn cmap_format4_segment_order() {
        let (a, z, lb, bq) = (0x41, 0x5a, 0x5b, 0x60);
        let cases = [
            ("adjacent", [(a, z), (lb, bq)], false),
            ("overlapping", [(a, z), (z - 1, lb)], true),
            ("repeated", [(a, z), (a, z)], true),
        ];
        for (name, segs, want_err) in cases {
            let n = segs.len() + 1;
            let mut b = vec![0; 16 + 8 * n];
            put16(&mut b, 0, 4);
            let len = b.len() as u16;
            put16(&mut b, 2, len);
            put16(&mut b, 6, 2 * n as u16);
            let all = segs.iter().copied().chain([(0xFFFF, 0xFFFF)]);
            for (i, (start, end)) in all.enumerate() {
                put16(&mut b, 14 + 2 * i, end);
                put16(&mut b, 16 + 2 * n + 2 * i, start);
            }
            let r = view(&b).parse_cmap_format4(&mut cmap_font(256));
            if want_err {
                invalid_with(r, "previous segment");
            } else {
                assert_eq!(r, Ok(()), "{name}");
            }
        }
    }

    /// `TestCMapFormat12GroupOrder`: groups are disjoint and ascending.
    #[test]
    fn cmap_format12_group_order() {
        let cases = [
            ("adjacent", [(0x41, 0x5a, 1), (0x5b, 0x60, 27)], false),
            ("overlapping", [(0x41, 0x5a, 1), (0x5a, 0x60, 27)], true),
            ("out of order", [(0x41, 0x5a, 1), (0x30, 0x39, 27)], true),
        ];
        for (name, groups, want_err) in cases {
            let mut b = vec![0; 16 + 12 * groups.len()];
            put16(&mut b, 0, 12);
            let len = b.len() as u32;
            put32(&mut b, 4, len);
            put32(&mut b, 12, groups.len() as u32);
            for (i, (start, end, glyph)) in groups.into_iter().enumerate() {
                put32(&mut b, 16 + 12 * i, start);
                put32(&mut b, 20 + 12 * i, end);
                put32(&mut b, 24 + 12 * i, glyph);
            }
            let r = view(&b).parse_cmap_format12(&mut cmap_font(256));
            if want_err {
                invalid_with(r, "previous group");
            } else {
                assert_eq!(r, Ok(()), "{name}");
            }
        }
    }

    fn cmap_format12(start: u32, end: u32, glyph: u32) -> Table {
        let mut bb = [0; 28];
        put16(&mut bb, 0, 12);
        put32(&mut bb, 4, 28);
        put32(&mut bb, 12, 1);
        put32(&mut bb, 16, start);
        put32(&mut bb, 20, end);
        put32(&mut bb, 24, glyph);
        table_for(&bb)
    }

    /// `cmapFormat4ForTest`: one segment, `glyphs` after the range offset.
    fn cmap_format4(start: u16, end: u16, delta: u16, range_off: u16, glyphs: &[u16]) -> Table {
        let mut bb = vec![0; 24 + glyphs.len() * 2];
        put16(&mut bb, 0, 4);
        let len = bb.len() as u16;
        put16(&mut bb, 2, len);
        put16(&mut bb, 6, 2);
        put16(&mut bb, 14, end);
        put16(&mut bb, 18, start);
        put16(&mut bb, 20, delta);
        put16(&mut bb, 22, range_off);
        for (i, &glyph) in glyphs.iter().enumerate() {
            put16(&mut bb, 24 + i * 2, glyph);
        }
        table_for(&bb)
    }

    #[test]
    fn cmap_format4_checks_dynamic_ranges() {
        let mut fd = cmap_font(2);
        let delta = (1 - 0x41i32) as u16;
        let valid = cmap_format4(0x41, 0x41, delta, 0, &[]);
        assert_eq!(valid.view().parse_cmap_format4(&mut fd), Ok(()));
        assert_eq!(fd.chars.get(&0x41), Some(&1));
        assert_eq!(fd.planes.get(&0), Some(&true));

        let descending = cmap_format4(0x42, 0x41, 0, 0, &[]);
        let r = descending.view().parse_cmap_format4(&mut cmap_font(2));
        invalid_with(r, "precedes start");

        let missing = cmap_format4(0x41, 0x41, 0, 2, &[]);
        let r = missing.view().parse_cmap_format4(&mut cmap_font(2));
        invalid_with(r, "glyph for code point");

        let bad = cmap_format4(0x41, 0x41, 0, 2, &[2]);
        let r = bad.view().parse_cmap_format4(&mut cmap_font(2));
        invalid_with(r, "exceeds glyph count");
    }

    #[test]
    fn cmap_format12_checks_groups() {
        let bmp = cmap_format12(0x41, 0x41, 1);
        let mut fd = cmap_font(2);
        assert_eq!(bmp.view().parse_cmap_format12(&mut fd), Ok(()));
        assert_eq!(fd.planes.get(&0), Some(&true));

        let valid = cmap_format12(0x10000, 0x10001, 1);
        let mut fd = cmap_font(3);
        assert_eq!(valid.view().parse_cmap_format12(&mut fd), Ok(()));
        assert_eq!(fd.chars.get(&0x10001), Some(&2));
        assert_eq!(fd.planes.get(&1), Some(&true));

        let descending = cmap_format12(2, 1, 0);
        let r = descending.view().parse_cmap_format12(&mut cmap_font(2));
        invalid_with(r, "precedes start");
        let beyond = cmap_format12(0x10FFFF, 0x110000, 0);
        let r = beyond.view().parse_cmap_format12(&mut cmap_font(2));
        invalid_with(r, "exceeds Unicode");
        let bad = cmap_format12(1, 2, 1);
        let r = bad.view().parse_cmap_format12(&mut cmap_font(2));
        invalid_with(r, "exceeds glyph count");
    }

    /// A cmap table with one encoding record whose subtable follows the record.
    fn cmap_table(platform: u16, encoding: u16, subtable: &Table) -> Table {
        let mut bb = vec![0; 12];
        put16(&mut bb, 2, 1);
        put16(&mut bb, 4, platform);
        put16(&mut bb, 6, encoding);
        put32(&mut bb, 8, 12);
        bb.extend_from_slice(&subtable.data[..subtable.size as usize]);
        table_for(&bb)
    }

    #[test]
    fn cmap_directory_checks_offsets_and_keeps_the_cause() {
        let mut bb = [0; 12];
        put16(&mut bb, 2, 1);
        put32(&mut bb, 8, 12);
        let r = run("cmap", table_for(&bb), &mut cmap_font(2));
        invalid_with(r, "encoding record 0");

        let valid = cmap_table(0, 10, &cmap_format12(0x10000, 0x10000, 1));
        let mut fd = cmap_font(2);
        let r = valid.view().parse_char_to_glyph_mapping_table(&mut fd);
        assert_eq!(r, Ok(()));
        assert_eq!(fd.chars.get(&0x10000), Some(&1));
    }

    #[test]
    fn cmap_without_a_usable_subtable_is_refused() {
        let unsupported = cmap_table(1, 0, &cmap_format12(0x41, 0x41, 1));
        let r = run("cmap", unsupported, &mut cmap_font(2));
        invalid_with(r, "unsupported encoding or format");

        // A format 14 subtable is skipped.
        let mut variation = [0; 28];
        put16(&mut variation, 0, 14);
        let subtable = table_for(&variation);
        let skipped = cmap_table(0, 5, &subtable);
        let r = run("cmap", skipped, &mut cmap_font(2));
        invalid_with(r, "unsupported encoding or format");
    }

    /// `TestParseRejectsShortTablesWithoutPanicking`.
    #[test]
    fn parse_rejects_short_tables() {
        for tag in PARSE_ORDER {
            let mut fd = Ttf {
                units_per_em: 1000,
                hor_metrics_count: 1,
                glyph_count: 1,
                ..Ttf::default()
            };
            let tables = tables_of(tag, table_for(&[0]));
            invalid_with(parse(&tables, tag, &mut fd), tag);
        }
    }

    /// `TestParseGuardsMissingDataDestinationAndParser`, less the `nil` cases.
    #[test]
    fn parse_guards_missing_and_unsupported_tables() {
        let mut fd = Ttf::default();
        invalid_with(parse(&Tables::new(), "head", &mut fd), "missing head table");
        // OS/2 is optional.
        assert_eq!(parse(&Tables::new(), "OS/2", &mut fd), Ok(()));
        let kern = tables_of("kern", table_for(&[0]));
        invalid_with(parse(&kern, "kern", &mut fd), "unsupported table parser");
    }

    #[test]
    fn font_header_rejects_invalid_core_fields() {
        let mut data = [0; 44];
        put32(&mut data, 12, HEAD_MAGIC_NUMBER);
        let r = run("head", table_for(&data), &mut Ttf::default());
        invalid_with(r, "unitsPerEm");

        put16(&mut data, 18, 1000);
        put32(&mut data, 12, 0);
        let r = run("head", table_for(&data), &mut Ttf::default());
        invalid_with(r, "magic number");
    }

    #[test]
    fn post_script_reads_signed_angle_and_fixed_pitch() {
        let mut data = [0; 16];
        put32(&mut data, 4, -98304i32 as u32);
        put32(&mut data, 12, 1);
        let mut fd = Ttf::default();
        let r = table_for(&data).view().parse_post_script_table(&mut fd);
        assert_eq!(r, Ok(()));
        assert_eq!(fd.italic_angle, -1.5);
        assert!(fd.fixed_pitch);
    }

    #[test]
    fn windows_metrics_checks_version_specific_size() {
        let mut data = [0; 72];
        put16(&mut data, 0, 2);
        let mut fd = Ttf {
            units_per_em: 1000,
            ..Ttf::default()
        };
        let r = run("OS/2", table_for(&data), &mut fd);
        invalid_with(r, "90 bytes");
    }

    /// `nameTableForTest`: one Windows English PostScript name record of `length` bytes.
    fn name_table(length: u16, name: &[u8]) -> Table {
        let mut bb = vec![0; 18];
        put16(&mut bb, 2, 1);
        put16(&mut bb, 4, 18);
        put16(&mut bb, 6, 3);
        put16(&mut bb, 8, 1);
        put16(&mut bb, 10, 0x0409);
        put16(&mut bb, 12, 6);
        put16(&mut bb, 14, length);
        bb.extend_from_slice(name);
        table_for(&bb)
    }

    #[test]
    fn naming_table_checks_records_and_strings() {
        let mut truncated = [0; 6];
        put16(&mut truncated, 2, 1);
        let r = run("name", table_for(&truncated), &mut Ttf::default());
        invalid_with(r, "name records");

        let short = name_table(4, &[0, b'A']);
        let r = short.view().parse_naming_table(&mut Ttf::default());
        invalid_with(r, "PostScript name record");
        let odd = name_table(1, b"A");
        let r = odd.view().parse_naming_table(&mut Ttf::default());
        invalid_with(r, "odd UTF-16");

        let mut fd = Ttf::default();
        let ok = name_table(2, &[0, b'A']);
        assert_eq!(ok.view().parse_naming_table(&mut fd), Ok(()));
        assert_eq!(fd.postscript_name, "A");
    }

    #[test]
    fn naming_table_reads_a_mac_roman_name_and_needs_a_name() {
        let mut bb = vec![0; 18];
        put16(&mut bb, 2, 1);
        put16(&mut bb, 4, 18);
        put16(&mut bb, 6, 1);
        put16(&mut bb, 12, 6);
        put16(&mut bb, 14, 2);
        bb.extend_from_slice(b"Ab");
        let mut fd = Ttf::default();
        assert_eq!(table_for(&bb).view().parse_naming_table(&mut fd), Ok(()));
        assert_eq!(fd.postscript_name, "Ab");

        put16(&mut bb, 12, 5);
        let r = run("name", table_for(&bb), &mut Ttf::default());
        invalid_with(r, "unable to identify PostScript name");
    }

    #[test]
    fn metric_tables_check_counts_and_lengths() {
        let mut fd = Ttf {
            units_per_em: 1000,
            ..Ttf::default()
        };
        let hhea = valid_table(36);
        let r = hhea.view().parse_horizontal_header_table(&mut fd);
        invalid_with(r, "numOfLongHorMetrics");
        let maxp = valid_table(6);
        let r = maxp.view().parse_maximum_profile(&mut Ttf::default());
        invalid_with(r, "numGlyphs");

        let hmtx = valid_table(4);
        let cases = [
            (0, "metrics count"),
            (3, "outside"),
            (1, "expected at least 6 bytes"),
        ];
        for (hor, want) in cases {
            let mut fd = Ttf {
                units_per_em: 1000,
                glyph_count: 2,
                hor_metrics_count: hor,
                ..Ttf::default()
            };
            invalid_with(hmtx.view().parse_horizontal_metrics_table(&mut fd), want);
        }
    }

    #[test]
    fn horizontal_metrics_repeat_the_last_advance() {
        let mut data = [0; 10];
        put16(&mut data, 0, 500);
        put16(&mut data, 4, 1024);
        let mut fd = Ttf {
            units_per_em: 2048,
            glyph_count: 3,
            hor_metrics_count: 2,
            ..Ttf::default()
        };
        let r = run("hmtx", table_for(&data), &mut fd);
        assert_eq!(r, Ok(()));
        assert_eq!(fd.glyph_widths, [244, 500, 500]);
    }

    /// `TestInstallTrueTypeRepPreservesParserErrorChain`.
    #[test]
    fn install_rep_keeps_the_parser_error() {
        let mut tables = tables_of("head", table_for(&[0]));
        let r = install_true_type_rep(&header(1), &mut tables).map(|_| ());
        invalid_with(r, "parse head table");
    }

    /// `TestCreateTTFRejectsInvalidInputs`, less its `nil` table case.
    #[test]
    fn create_ttf_rejects_invalid_inputs() {
        let name = |t: Table| tables_of("name", t);
        let bad_tag = tables_of("bad", valid_table(4));
        let bad_padded = Table {
            chksum: 0,
            off: 0,
            size: 3,
            padded: 3,
            data: vec![0; 3],
        };
        let bad_data = Table {
            chksum: 0,
            off: 0,
            size: 3,
            padded: 4,
            data: vec![0; 3],
        };
        let cases = [
            (vec![0; 11], name(valid_table(4)), "font header"),
            (vec![0; 12], name(valid_table(4)), "unsupported version"),
            (header(0), Tables::new(), "missing tables"),
            (header(2), name(valid_table(4)), "table count"),
            (header(1), bad_tag, "expected 4 bytes"),
            (header(1), name(bad_padded), "padded size"),
            (header(1), name(bad_data), "data length"),
        ];
        for (hdr, mut tables, want) in cases {
            invalid_with(create_ttf(&hdr, &mut tables).map(|_| ()), want);
        }
    }

    #[test]
    fn create_ttf_rejects_offset_overflow() {
        let r = next_ttf_offset(u64::from(u32::MAX) - 1, 4).map(|_| ());
        invalid_with(r, "exceeds uint32");
    }

    #[test]
    fn create_ttf_does_not_mutate_tables_on_error() {
        let mut glyf = valid_table(4);
        glyf.off = 99;
        glyf.chksum = 77;
        let mut tables = tables_of("glyf", glyf);
        let broken = Table {
            chksum: 0,
            off: 0,
            size: 3,
            padded: 3,
            data: vec![0; 3],
        };
        tables.insert(b"name".to_vec(), broken);
        assert!(create_ttf(&header(2), &mut tables).is_err());
        let glyf = tbl(&tables, "glyf");
        assert_eq!((glyf.off, glyf.chksum), (99, 77));
    }

    #[test]
    fn create_ttf_commits_metadata_after_success() {
        let mut name = valid_table(4);
        name.off = 99;
        let mut tables = tables_of("name", name);
        let bb = create_ttf(&header(1), &mut tables).expect("builds");
        assert_eq!(bb.len(), 32);
        let off = tbl(&tables, "name").off;
        assert_eq!(off, 28);
        assert_eq!(u32_at(&bb, 20), off);
    }

    #[test]
    fn create_ttf_recomputes_loca_and_glyf_checksums() {
        let mut glyf = valid_table(4);
        glyf.data = vec![0, 0, 0, 7];
        glyf.chksum = 1;
        let mut tables = tables_of("glyf", glyf);
        let bb = create_ttf(&header(1), &mut tables).expect("builds");
        assert_eq!(u32_at(&bb, 16), 7);
        assert_eq!(tbl(&tables, "glyf").chksum, 7);
    }

    #[test]
    fn table_checksum_skips_the_head_adjustment() {
        let data = [0, 0, 0, 1, 0, 0, 0, 2, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 4];
        assert_eq!(calc_table_checksum(b"head", &data), 7);
        assert_eq!(calc_table_checksum(b"name", &data), 6);
    }

    #[test]
    fn a_wrong_directory_checksum_is_corrected() {
        let mut bb = header(1);
        bb.resize(32, 0);
        bb[12..16].copy_from_slice(b"name");
        put32(&mut bb, 16, 1);
        put32(&mut bb, 20, 28);
        put32(&mut bb, 24, 4);
        put32(&mut bb, 28, 5);
        let parsed = header_and_tables(&bb, 0, 32).map(|(_, tables)| tables);
        let sum = parsed.map(|tables| tbl(&tables, "name").chksum);
        assert_eq!(sum, Ok(5));
    }

    #[test]
    fn reads_never_panic_on_truncated_input() {
        let (_, file) = super::super::roboto().expect("Roboto installs");
        for len in 0..file.len().min(400) {
            let _ = header_and_tables(&file[..len], 0, file.len() as i64);
            let _ = header_and_tables(&file[..len], 0, len as i64);
        }
    }
}
