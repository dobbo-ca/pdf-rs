//! The Type 0 font objects of an embedded subset font, and their update once the text is known
//! (Go: pdfcpu/font/fontDict.go `type0FontDict` and `UpdateUserfonts`, `TTFLight` embedding).
//!
//! Form fill embeds only Type 0 fonts without a script, so the TrueType, core and CJK font
//! dictionaries are not ported, and neither is `type0FontDict`'s update of an existing
//! dictionary. [`cjk`], [`rtl`], [`lang`] and [`script_for_encoding`] describe the fonts that
//! fill finds in a form.

use super::cmap::{to_unicode_cmap, used_gids_from_cmap};
use super::repository::{subset, user_font};
use super::{TTFLight, validate_ttf_light};
use crate::error::{Error, Sentinel};
use crate::form::layout::{USED_FONT_BYTES, USED_GID_BYTES};
use crate::ledger::Bytes;
use crate::model::{EntryObject, XRefTable};
use crate::object::{Array, Dict, Object, Ref, StreamDict, array_copy_bytes};
use crate::write::check;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;

/// The CJK font script codes (ISO 15924) and their encodings (`cjkParms`).
const CJK_SCRIPTS: [(&str, &str); 7] = [
    ("HANS", "UniGB-UTF16-H"),
    ("HANT", "UniCNS-UTF16-H"),
    ("HIRA", "UniJIS-UTF16-H"),
    ("KANA", "UniJIS-UTF16-H"),
    ("JPAN", "UniJIS-UTF16-H"),
    ("HANG", "UniKS-UTF16-H"),
    ("KORE", "UniKS-UTF16-H"),
];

/// `ScriptForEncoding`: the script of a CJK encoding, else empty. Where two scripts share an
/// encoding Go's answer is random; here it is the first of the table.
pub fn script_for_encoding(encoding: &[u8]) -> &'static str {
    let mut scripts = CJK_SCRIPTS.iter();
    let found = scripts.find(|(_, e)| e.as_bytes() == encoding);
    found.map_or("", |(script, _)| script)
}

/// `CJK`: whether `script`, or without one `lang`, implies a CJK font.
pub fn cjk(script: &str, lang: &[u8]) -> bool {
    if !script.is_empty() {
        return CJK_SCRIPTS.iter().any(|(s, _)| *s == script);
    }
    matches!(lang, b"ja" | b"ko" | b"zh")
}

/// `RTL`: whether `lang` implies a right-to-left script.
pub fn rtl(lang: &[u8]) -> bool {
    matches!(lang, b"ar" | b"fa" | b"he" | b"ur")
}

/// `ErrCorruptFontDict` behind `msg`.
fn corrupt_dict(msg: impl Into<Box<str>>) -> Error {
    Error::Sentinel(Sentinel::CorruptFontDict).context(msg)
}

/// The dictionary of the one font of the `DescendantFonts` value `o`.
fn descendant_font(x: &mut XRefTable, o: &Object) -> Result<Option<Dict>, Error> {
    let a = x.dereference_array(o)?;
    let Some([first]) = a.map(Vec::as_slice) else {
        return Err(corrupt_dict("expected one descendant font"));
    };
    let first = first.clone();
    Ok(x.dereference_dict(&first)?.cloned())
}

/// `Lang`: the language of the font descriptor of `font_dict`, empty if there is none.
pub fn lang(x: &mut XRefTable, font_dict: &Dict) -> Result<Vec<u8>, Error> {
    let descendant;
    let o = if let Some(o) = font_dict.find(b"FontDescriptor") {
        o
    } else {
        let Some(o) = font_dict.find(b"DescendantFonts") else {
            return Err(corrupt_dict("font language"));
        };
        descendant = descendant_font(x, o)?.unwrap_or_default();
        match descendant.find(b"FontDescriptor") {
            Some(o) => o,
            None => return Ok(Vec::new()),
        }
    };
    let fd = x.dereference_dict(o)?.cloned().unwrap_or_default();
    let (name, _) = x
        .dereference_name_entry(&fd, b"Lang")
        .map_err(|e| e.context("font descriptor Lang"))?;
    Ok(name.unwrap_or_default())
}

/// The objects of an embedded font that an update rewrites (the part of Go's `FontResource`
/// that `UpdateUserfont` reads).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FontRefs {
    to_unicode: Ref,
    font_file: Ref,
    w: Ref,
    cid_set: Ref,
}

/// `IndRefsForUserfontUpdate`: the references of the Type 0 font dictionary `d`.
fn userfont_refs(x: &mut XRefTable, d: &Dict) -> Result<FontRefs, Error> {
    let mut name = None;
    for key in [b"Name".as_slice(), b"BaseFont"] {
        let entry = x.dereference_name_entry(d, key);
        let key = String::from_utf8_lossy(key);
        name = entry.map_err(|e| e.context(format!("font dict {key}")))?.0;
        if name.is_some() {
            break;
        }
    }
    let name = name.map(|n| String::from_utf8_lossy(&n).into_owned());
    let name = name.unwrap_or_else(|| "<unknown>".into());
    let phase = format!("font {name}: inspect user font references");
    let bad = |what: &str| corrupt_dict(format!("{phase}: {what}"));

    let (encoding, _) = x
        .dereference_name_entry(d, b"Encoding")
        .map_err(|e| e.context(phase.clone()))?;
    if encoding.as_deref() != Some(b"Identity-H") {
        return Err(bad("invalid encoding"));
    }
    let to_unicode = d
        .indirect_ref_entry(b"ToUnicode")
        .ok_or_else(|| bad("missing ToUnicode reference"))?;
    let o = d
        .find(b"DescendantFonts")
        .ok_or_else(|| bad("missing descendant fonts"))?;
    let df = descendant_font(x, o)
        .map_err(|e| e.context(phase.clone()))?
        .unwrap_or_default();
    let w = df
        .indirect_ref_entry(b"W")
        .ok_or_else(|| bad("missing W reference"))?;
    let o = df
        .find(b"FontDescriptor")
        .ok_or_else(|| bad("missing font descriptor"))?;
    let fd = x
        .dereference_dict(o)
        .map_err(|e| e.context(phase.clone()))?
        .cloned()
        .unwrap_or_default();
    let cid_set = fd
        .indirect_ref_entry(b"CIDSet")
        .ok_or_else(|| bad("missing CIDSet reference"))?;
    let font_file = fd
        .indirect_ref_entry(b"FontFile2")
        .ok_or_else(|| bad("missing FontFile2 reference"))?;
    Ok(FontRefs {
        to_unicode,
        font_file,
        w,
        cid_set,
    })
}

fn as_stream(o: &mut Object) -> Option<&mut StreamDict> {
    match o {
        Object::Stream(sd) => Some(sd),
        _ => None,
    }
}

fn as_array(o: &mut Object) -> Option<&mut Array> {
    match o {
        Object::Array(a) => Some(a),
        _ => None,
    }
}

/// `referencedFontObject`: the object of the entry of `r`, which `pick` expects.
fn referenced<'a, T>(
    x: &'a mut XRefTable,
    r: Ref,
    font_name: &str,
    what: &str,
    expected: &str,
    pick: fn(&mut Object) -> Option<&mut T>,
) -> Result<&'a mut T, Error> {
    let bad = |msg: String| corrupt_dict(format!("font {font_name}: {what}: {msg}"));
    let Ref { num, generation } = r;
    let Some(entry) = x.entry_mut(num) else {
        return Err(bad(format!("missing xref entry for {num} {generation} R")));
    };
    let found = match &mut entry.object {
        Some(EntryObject::Obj(o)) => pick(o),
        _ => None,
    };
    found.ok_or_else(|| bad(format!("{num} {generation} R: expected {expected}")))
}

/// `insertFontObject`.
fn insert(x: &mut XRefTable, font_name: &str, what: &str, o: Object) -> Result<Ref, Error> {
    let msg = || format!("font {font_name}: {what}: insert object");
    x.ind_ref_for_new_object(o).map_err(|e| e.context(msg()))
}

/// A Flate stream of `data` with its `Length1`: a new object, or the new content of the stream
/// `r` (`flateEncodedStreamIndRef` and Go's updates in place). `Length1` is the length of `data`;
/// Go's `InsertInt` keeps the old one on an update (docs/go-differences.md).
fn put_stream(
    x: &mut XRefTable,
    font_name: &str,
    what: &str,
    r: Option<Ref>,
    data: Bytes,
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    let len = i64::try_from(data.len()).unwrap_or(i64::MAX);
    let mut sd = match r {
        None => x.new_stream_dict_for_buf(data),
        Some(r) => {
            let old = referenced(x, r, font_name, what, "stream dictionary", as_stream)?;
            let mut sd = old.clone();
            sd.content = Some(data);
            sd
        }
    };
    sd.dict.set(b"Length1", Object::Integer(len));
    let msg = || format!("font {font_name}: {what}: encode stream");
    sd.encode(x.mem(), cancel).map_err(|e| e.context(msg()))?;
    let o = Object::Stream(Box::new(sd));
    let Some(r) = r else {
        return insert(x, font_name, what, o);
    };
    if let Some(entry) = x.entry_mut(r.num) {
        entry.object = Some(EntryObject::Obj(o));
    }
    Ok(r)
}

/// `ttfSubFontFile`: the font file cut down to the used glyphs of the font.
fn sub_font_file(
    x: &mut XRefTable,
    font_name: &str,
    r: Option<Ref>,
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    check(cancel)?;
    let none = BTreeSet::new();
    let used = x.used_gids.get(font_name.as_bytes()).unwrap_or(&none);
    let data = subset(font_name, used, x.mem(), cancel)
        .map_err(|e| e.context("embed subset font"))?;
    let what = match r {
        Some(_) => "update subset stream",
        None => "embed subset stream",
    };
    put_stream(x, font_name, what, r, data, cancel)
}

/// The error of a used glyph that the font does not have.
fn check_gids(x: &XRefTable, font: &TTFLight, font_name: &str, what: &str) -> Result<(), Error> {
    let count = usize::try_from(font.glyph_count).unwrap_or(0);
    let count = count.min(font.glyph_widths.len());
    let used = x.used_gids.get(font_name.as_bytes());
    let gid = used.and_then(|u| u.iter().find(|&&g| usize::from(g) >= count));
    match gid {
        Some(gid) => Err(corrupt_dict(format!(
            "font {font_name}: {what}: glyph ID {gid} outside 0..{}",
            count.saturating_sub(1)
        ))),
        None => Ok(()),
    }
}

/// `CIDSet`: a bit for each used glyph.
fn cid_set(
    x: &mut XRefTable,
    font: &TTFLight,
    font_name: &str,
    r: Option<Ref>,
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    let what = match r {
        Some(_) => "update CID set",
        None => "create CID set",
    };
    check_gids(x, font, font_name, what)?;
    let n = usize::try_from(font.glyph_count).unwrap_or(0) / 8 + 1;
    let (mut bits, held) = x.mem().alloc_zeroed(n)?;
    for &gid in x.used_gids.get(font_name.as_bytes()).into_iter().flatten() {
        if let Some(b) = bits.get_mut(usize::from(gid / 8)) {
            *b |= 0x80 >> (gid % 8);
        }
    }
    let data = Bytes::new(bits, n, Some(held));
    put_stream(x, font_name, what, r, data, cancel)
}

fn int(v: usize) -> Object {
    Object::Integer(i64::try_from(v).unwrap_or(i64::MAX))
}

fn width(w: i32) -> Object {
    Object::Integer(i64::from(w))
}

/// `wArr`: the widths of the glyphs `from..=thru`.
fn w_arr(widths: &[i32], from: usize, thru: usize) -> Object {
    let w = widths.get(from..=thru).unwrap_or_default();
    Object::Array(w.iter().copied().map(width).collect())
}

/// `calcWidthArray` with `handleEqualWidths` and `finalizeWidths`: the `W` array of the glyphs
/// `used`, or of all glyphs without a used set. Glyphs of the default width 1000 are left out.
fn calc_width_array(widths: &[i32], used: Option<&BTreeSet<u16>>) -> Array {
    let glyphs: Vec<(usize, i32)> = match used {
        Some(used) => {
            let gids = used.iter().map(|&g| usize::from(g));
            gids.map(|g| (g, widths.get(g).copied().unwrap_or(0)))
                .collect()
        }
        None => widths.iter().copied().enumerate().collect(),
    };
    let mut a = Array::new();
    // The block in progress starts at glyph `g0` of width `w0`; `gl` and `wl` are its last.
    let (mut g0, mut w0, mut gl, mut wl) = (0, 0, 0, 0);
    let (mut start, mut equal, mut skip) = (true, false, false);
    for (g, w) in glyphs {
        if start {
            start = false;
            if w == 1000 {
                skip = true;
                continue;
            }
            (g0, w0, gl, wl) = (g, w, g, w);
            continue;
        }
        if skip {
            if w != 1000 {
                (g0, w0, gl, wl) = (g, w, g, w);
                (skip, equal) = (false, false);
            }
            continue;
        }
        if equal {
            if w == 1000 || w != wl || g - gl > 1 {
                a.extend([int(g0), int(gl), width(w0)]);
                if w == 1000 {
                    skip = true;
                } else {
                    (g0, w0, gl, wl) = (g, w, g, w);
                }
                equal = false;
            } else {
                gl = g;
            }
            continue;
        }
        if w == 1000 {
            a.extend([int(g0), w_arr(widths, g0, gl)]);
            skip = true;
            continue;
        }
        if g - gl > 1 {
            a.extend([int(g0), w_arr(widths, g0, gl)]);
            (g0, w0, gl, wl) = (g, w, g, w);
            continue;
        }
        if w == wl {
            if g - g0 > 1 {
                let thru = gl.saturating_sub(1).max(g0);
                a.extend([int(g0), w_arr(widths, g0, thru)]);
                (g0, w0) = (gl, wl);
            }
            equal = true;
            gl = g;
            continue;
        }
        (gl, wl) = (g, w);
    }
    if !skip {
        if equal {
            a.extend([int(g0), int(gl), width(w0)]);
        } else {
            a.extend([int(g0), w_arr(widths, g0, gl)]);
        }
    }
    a
}

/// `CIDWidths`: the `W` array, or `None` (and no change) if it is empty.
fn cid_widths(
    x: &mut XRefTable,
    font: &TTFLight,
    font_name: &str,
    r: Option<Ref>,
) -> Result<Option<Ref>, Error> {
    let what = match r {
        Some(_) => "update CID widths",
        None => "create CID widths",
    };
    check_gids(x, font, font_name, what)?;
    let used = x.used_gids.get(font_name.as_bytes());
    let a = calc_width_array(&font.glyph_widths, used);
    if a.is_empty() {
        return Ok(None);
    }
    x.held.grow_by(array_copy_bytes(&a))?;
    let Some(r) = r else {
        return insert(x, font_name, what, Object::Array(a)).map(Some);
    };
    *referenced(x, r, font_name, what, "array", as_array)? = a;
    Ok(Some(r))
}

/// `CIDFontDescriptor`, with the subset font file and the CID set.
fn cid_font_descriptor(
    x: &mut XRefTable,
    font: &TTFLight,
    font_name: &str,
    base_font: &[u8],
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    check(cancel)?;
    // FixedPitch, Nonsymbolic (symbolic fonts are unsupported) and Italic.
    let mut flags = 0x20;
    if font.fixed_pitch {
        flags |= 0x01;
    }
    if font.italic_angle != 0.0 {
        flags |= 0x40;
    }
    let bbox = [font.ll_x, font.ll_y, font.ur_x, font.ur_y];
    let file = sub_font_file(x, font_name, None, cancel)?;
    let set = cid_set(x, font, font_name, None, cancel)?;
    let mut d = Dict::default();
    d.set(b"Type", Object::name("FontDescriptor"));
    d.set(b"FontName", Object::name(base_font));
    d.set(b"Flags", Object::Integer(flags));
    d.set(b"FontBBox", Object::Array(bbox.map(Object::Float).to_vec()));
    d.set(b"ItalicAngle", Object::Float(font.italic_angle));
    d.set(b"Ascent", width(font.ascent));
    d.set(b"Descent", width(font.descent));
    d.set(b"CapHeight", width(font.cap_height));
    // Irrelevant for embedded files.
    d.set(b"StemV", Object::Integer(70));
    d.set(b"FontFile2", Object::Ref(file));
    d.set(b"CIDSet", Object::Ref(set));
    insert(x, font_name, "create CID font descriptor", Object::Dict(d))
}

/// `CIDFontDict`: the descendant font of the Type 0 font.
fn cid_font_dict(
    x: &mut XRefTable,
    font: &TTFLight,
    font_name: &str,
    base_font: &[u8],
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    check(cancel)?;
    let descriptor = cid_font_descriptor(x, font, font_name, base_font, cancel)?;
    let mut info = Dict::default();
    info.set(b"Ordering", Object::string("Identity"));
    info.set(b"Registry", Object::string("Adobe"));
    info.set(b"Supplement", Object::Integer(0));
    let mut d = Dict::default();
    d.set(b"Type", Object::name("Font"));
    d.set(b"Subtype", Object::name("CIDFontType2"));
    d.set(b"BaseFont", Object::name(base_font));
    d.set(b"CIDSystemInfo", Object::Dict(info));
    d.set(b"FontDescriptor", Object::Ref(descriptor));
    d.set(b"CIDToGIDMap", Object::name("Identity"));
    if let Some(w) = cid_widths(x, font, font_name, None)? {
        d.set(b"W", Object::Ref(w));
    }
    insert(x, font_name, "create CID font dictionary", Object::Dict(d))
}

/// The installed font `font_name`, validated (`UserFont`, `validateEmbeddingMetrics`).
fn embeddable(font_name: &str, cancel: &AtomicBool) -> Result<&'static TTFLight, Error> {
    check(cancel)?;
    let Some(font) = user_font(font_name) else {
        return Err(Error::Corrupt(format!(
            "font {font_name} not available: unknown font"
        )));
    };
    validate_ttf_light(font, cancel).map_err(|e| e.context(format!("font {font_name}")))?;
    Ok(font)
}

/// `type0FontDict` without a script, a language or an existing dictionary: a new Type 0 font of
/// the installed font `font_name`, to be filled by [`update_userfonts`]. `random` picks the
/// six letters of the subset prefix.
///
/// # Errors
/// [`Error::Corrupt`] for a font that is not installed, [`Error::Cancelled`], the errors of
/// `random`, of the subsetter and of the object insertion, and the ledger's.
pub fn type0_font_dict(
    x: &mut XRefTable,
    font_name: &str,
    random: fn(&mut [u8]) -> Result<(), Error>,
    cancel: &AtomicBool,
) -> Result<Ref, Error> {
    let font = embeddable(font_name, cancel)?;
    let mut prefix = [0; 6];
    random(&mut prefix)?;
    let prefix = prefix.map(|b| b'A' + b % 26);
    let base_font = [prefix.as_slice(), b"+", font_name.as_bytes()].concat();
    let descendant = cid_font_dict(x, font, font_name, &base_font, cancel)?;
    let mut d = Dict::default();
    d.insert_name(b"Type", b"Font");
    d.insert_name(b"Subtype", b"Type0");
    d.insert_name(b"BaseFont", &base_font);
    d.insert_name(b"Name", font_name.as_bytes());
    d.insert_name(b"Encoding", b"Identity-H");
    d.set(
        b"DescendantFonts",
        Object::Array(vec![Object::Ref(descendant)]),
    );
    let none = BTreeSet::new();
    let used = x.used_gids.get(font_name.as_bytes()).unwrap_or(&none);
    let cmap = to_unicode_cmap(font, used);
    let data = x.mem().bytes_from(&cmap, cmap.len())?;
    let to_unicode = put_stream(x, font_name, "create ToUnicode map", None, data, cancel)?;
    d.set(b"ToUnicode", Object::Ref(to_unicode));
    // The new font has used no glyph yet.
    x.used_gids.remove(font_name.as_bytes());
    let what = "create Type0 font dictionary";
    insert(x, font_name, what, Object::Dict(d))
}

/// `usedGIDsFromCMapIndRef`: adds the glyphs of the ToUnicode CMap `r`, read within the decode
/// limit, to the used glyphs of the font.
fn merge_cmap_gids(
    x: &mut XRefTable,
    font_name: &str,
    r: Ref,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let (sd, _) = x
        .dereference_stream_dict(&Object::Ref(r))
        .map_err(|e| e.context("dereference ToUnicode CMap"))?;
    let Some(mut sd) = sd else {
        return Err(Error::Corrupt("missing ToUnicode CMap stream".into()));
    };
    x.decode_stream(&mut sd, cancel)
        .map_err(|e| e.context("decode ToUnicode CMap"))?;
    let content = sd.content.as_deref().unwrap_or_default();
    let gids = used_gids_from_cmap(content, cancel)
        .map_err(|e| e.context("parse ToUnicode CMap"))?;
    let key = font_name.as_bytes();
    if !x.used_gids.contains_key(key) {
        x.held.grow_by(USED_FONT_BYTES + key.len() as u64)?;
    }
    let used = x.used_gids.entry(key.to_vec()).or_default();
    for gid in gids {
        if !used.contains(&gid) {
            x.held.grow_by(USED_GID_BYTES)?;
            used.insert(gid);
        }
    }
    Ok(())
}

/// `UpdateUserfont`: rewrites the ToUnicode CMap, font file, widths and CID set of a font for
/// the glyphs it has used, those of its CMap included.
fn update_userfont(
    x: &mut XRefTable,
    font_name: &str,
    refs: FontRefs,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    let font = embeddable(font_name, cancel)?;
    merge_cmap_gids(x, font_name, refs.to_unicode, cancel)
        .map_err(|e| e.context(format!("font {font_name}: read used glyphs")))?;
    let none = BTreeSet::new();
    let used = x.used_gids.get(font_name.as_bytes()).unwrap_or(&none);
    let cmap = to_unicode_cmap(font, used);
    let data = x.mem().bytes_from(&cmap, cmap.len())?;
    let what = "update ToUnicode map";
    put_stream(x, font_name, what, Some(refs.to_unicode), data, cancel)?;
    sub_font_file(x, font_name, Some(refs.font_file), cancel)?;
    cid_widths(x, font, font_name, Some(refs.w))?;
    cid_set(x, font, font_name, Some(refs.cid_set), cancel)?;
    Ok(())
}

/// `UpdateUserfonts`: updates the fonts of `fonts` (name to Type 0 font dictionary) that have
/// used glyphs.
///
/// # Errors
/// [`Sentinel::CorruptFontDict`] for a font dictionary that is not one [`type0_font_dict`] can
/// make, [`Error::Corrupt`] for a corrupt ToUnicode CMap or a font that is not installed,
/// [`Error::Cancelled`], the errors of the dereference, decode, subset and encode, and the
/// ledger's.
pub fn update_userfonts(
    x: &mut XRefTable,
    fonts: &BTreeMap<String, Ref>,
    cancel: &AtomicBool,
) -> Result<(), Error> {
    check(cancel)?;
    for (name, &r) in fonts {
        check(cancel)?;
        let used = x.used_gids.get(name.as_bytes());
        if used.is_none_or(BTreeSet::is_empty) {
            continue;
        }
        let d = x
            .dereference_dict_ref(r)
            .map_err(|e| e.context(format!("font {name}: dereference font dictionary")))?
            .cloned();
        let Some(d) = d else {
            return Err(corrupt_dict(format!(
                "font {name}: missing font dictionary"
            )));
        };
        let refs = userfont_refs(x, &d)
            .map_err(|e| e.context(format!("font {name}: inspect font dictionary")))?;
        update_userfont(x, name, refs, cancel)
            .map_err(|e| e.context(format!("finalize font {name}")))?;
    }
    Ok(())
}

/// `pdfcpu/font/fontDict_test.go` and the reachable cases of `font_error_handling_test.go`, over
/// the embedded Roboto. Go's cases of a missing xref table, a nil map or a missing update
/// reference cannot be written here.
#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::super::ROBOTO;
    use super::*;
    use crate::config::Limits;
    use crate::doc::create::create_xref_table_with_root_dict;
    use crate::env::parity_random;
    use crate::form::layout::prep_bytes;
    use crate::model::Entry;

    static GO: AtomicBool = AtomicBool::new(false);

    fn blank() -> XRefTable {
        create_xref_table_with_root_dict(&Limits::default()).unwrap()
    }

    fn dict(x: &mut XRefTable, r: Ref) -> Dict {
        x.dereference_dict_ref(r).unwrap().unwrap().clone()
    }

    fn content(x: &mut XRefTable, r: Ref) -> Vec<u8> {
        let sd = x.dereference_stream_dict(&Object::Ref(r)).unwrap().0.unwrap();
        sd.content.unwrap().to_vec()
    }

    fn refs(x: &mut XRefTable, font: Ref) -> FontRefs {
        let d = dict(x, font);
        userfont_refs(x, &d).unwrap()
    }

    fn used(x: &XRefTable) -> Vec<u16> {
        x.used_gids.get(ROBOTO.as_bytes()).into_iter().flatten().copied().collect()
    }

    fn show(x: &mut XRefTable, text: &str) {
        prep_bytes(x, text.as_bytes(), ROBOTO, true, false, false, &GO).unwrap();
    }

    #[test]
    fn a_new_font_has_a_prefix_and_no_glyph() {
        let mut x = blank();
        show(&mut x, "gone");
        let font = type0_font_dict(&mut x, ROBOTO, parity_random, &GO).unwrap();
        assert!(x.used_gids.is_empty());
        let d = dict(&mut x, font);
        assert_eq!(d.name_entry(b"BaseFont"), Some(&b"ABCDEF+Roboto-Regular"[..]));
        assert_eq!(d.name_entry(b"Name"), Some(ROBOTO.as_bytes()));
        assert_eq!(d.name_entry(b"Encoding"), Some(&b"Identity-H"[..]));
        refs(&mut x, font);
    }

    #[test]
    fn unknown_font_and_cancel() {
        let mut x = blank();
        let err = type0_font_dict(&mut x, "Demo", parity_random, &GO).unwrap_err();
        assert!(err.to_string().ends_with("unknown font"), "{err}");
        let stop = AtomicBool::new(true);
        let err = type0_font_dict(&mut x, ROBOTO, parity_random, &stop).unwrap_err();
        assert_eq!(err, Error::Cancelled);
        assert_eq!(update_userfonts(&mut x, &BTreeMap::new(), &stop), Err(Error::Cancelled));
    }

    /// `TestUpdateUserfontUpdatesExistingObjectsInPlace`, and a second update that keeps the
    /// glyphs of the first through the ToUnicode CMap.
    #[test]
    fn updates_in_place_and_merges_the_cmap_glyphs() {
        let mut x = blank();
        let font = type0_font_dict(&mut x, ROBOTO, parity_random, &GO).unwrap();
        let fonts = BTreeMap::from([(ROBOTO.to_string(), font)]);
        let r = refs(&mut x, font);
        let empty = content(&mut x, r.font_file);

        // No used glyph: nothing changes.
        update_userfonts(&mut x, &fonts, &GO).unwrap();
        assert_eq!(content(&mut x, r.font_file), empty);

        show(&mut x, "AB");
        let first = used(&x);
        let objects = x.table.len();
        update_userfonts(&mut x, &fonts, &GO).unwrap();
        assert_eq!(x.table.len(), objects);
        assert_eq!(refs(&mut x, font), r);
        assert!(content(&mut x, r.font_file).len() > empty.len());

        // A fresh table of used glyphs, as for a document that was read again.
        x.used_gids.clear();
        show(&mut x, "CD");
        let second = used(&x);
        update_userfonts(&mut x, &fonts, &GO).unwrap();
        let mut both = [first, second].concat();
        both.sort_unstable();
        assert_eq!(used(&x), both);
        let cmap = content(&mut x, r.to_unicode);
        let mapped = used_gids_from_cmap(&cmap, &GO).unwrap();
        assert_eq!(mapped.into_iter().collect::<Vec<_>>(), both);
        let set = content(&mut x, r.cid_set);
        let bit = |g: u16| set[usize::from(g / 8)] & (0x80 >> (g % 8)) != 0;
        assert!(both.iter().all(|&g| bit(g)));
    }

    /// `Length1` is the length of the decoded stream, also after an update (Go keeps the old one).
    #[test]
    fn length1_is_the_decoded_length_after_a_fill() {
        let mut x = blank();
        let font = type0_font_dict(&mut x, ROBOTO, parity_random, &GO).unwrap();
        let fonts = BTreeMap::from([(ROBOTO.to_string(), font)]);
        let r = refs(&mut x, font);
        show(&mut x, "AB");
        update_userfonts(&mut x, &fonts, &GO).unwrap();
        for r in [r.font_file, r.to_unicode, r.cid_set] {
            let sd = x.dereference_stream_dict(&Object::Ref(r)).unwrap().0.unwrap();
            let len = sd.content.as_deref().unwrap().len();
            assert_eq!(sd.dict.int_entry(b"Length1"), i64::try_from(len).ok());
        }
    }

    /// `TestIndRefsForUserfontUpdateRequiresUpdateReferences`.
    #[test]
    fn refs_require_update_references() {
        let r = Object::Ref(Ref { num: 7, generation: 0 });
        for missing in ["FontFile2", "W", "CIDSet"] {
            let mut fd = Dict::default();
            let mut df = Dict::default();
            for key in ["FontFile2", "CIDSet", "W"] {
                if key != missing {
                    let d = if key == "W" { &mut df } else { &mut fd };
                    d.set(key.as_bytes(), r.clone());
                }
            }
            df.set(b"FontDescriptor", Object::Dict(fd));
            let mut d = Dict::default();
            d.set(b"Name", Object::name("Demo"));
            d.set(b"Encoding", Object::name("Identity-H"));
            d.set(b"ToUnicode", r.clone());
            d.set(b"DescendantFonts", Object::Array(vec![Object::Dict(df)]));
            let err = userfont_refs(&mut blank(), &d).unwrap_err();
            assert!(err.is(Sentinel::CorruptFontDict), "{err}");
            let msg = err.to_string();
            for part in ["font Demo", "inspect user font references", missing] {
                assert!(msg.contains(part), "{msg}");
            }
        }
    }

    /// `TestCIDSetRejectsGlyphIDOutsideGlyphCount`.
    #[test]
    fn cid_set_and_widths_reject_a_glyph_outside_the_font() {
        let font = TTFLight {
            glyph_count: 2,
            glyph_widths: vec![500, 600],
            ..TTFLight::default()
        };
        let mut x = blank();
        x.used_gids.insert(b"Demo".to_vec(), BTreeSet::from([2]));
        let err = cid_set(&mut x, &font, "Demo", None, &GO).unwrap_err();
        assert!(err.to_string().contains("glyph ID 2 outside 0..1"), "{err}");
        let err = cid_widths(&mut x, &font, "Demo", None).unwrap_err();
        assert!(err.is(Sentinel::CorruptFontDict), "{err}");
    }

    /// `TestReferencedFontUpdatesUseCheckedObjectBoundary` and
    /// `TestReferencedFontObjectRejects*`.
    #[test]
    fn updates_check_the_referenced_object() {
        let font = user_font(ROBOTO).unwrap();
        let mut x = blank();
        x.table.insert(7, Entry::gen0(Object::name("wrong")));
        for num in [7, 99] {
            let r = Some(Ref { num, generation: 0 });
            let data = x.mem().bytes_from(b"data", 4).unwrap();
            let errors = [
                put_stream(&mut x, ROBOTO, "update ToUnicode map", r, data, &GO).unwrap_err(),
                sub_font_file(&mut x, ROBOTO, r, &GO).unwrap_err(),
                cid_set(&mut x, font, ROBOTO, r, &GO).unwrap_err(),
                cid_widths(&mut x, font, ROBOTO, r).unwrap_err(),
            ];
            for err in errors {
                assert!(err.is(Sentinel::CorruptFontDict), "{err}");
                assert!(err.to_string().contains("font Roboto-Regular: update"), "{err}");
            }
        }
    }

    /// `TestToUnicodeUsesConfiguredDecodeLimit`.
    #[test]
    fn cmap_read_back_is_within_the_decode_limit() {
        let mut x = blank();
        let data = x.mem().bytes_from(b"         ", 9).unwrap();
        let r = put_stream(&mut x, ROBOTO, "create", None, data, &GO).unwrap();
        let stream = x.entry_mut(r.num).and_then(|e| e.object.as_mut());
        let Some(EntryObject::Obj(Object::Stream(sd))) = stream else {
            panic!("no stream");
        };
        sd.content = None;
        x.conf.limits.max_decode_bytes = 8;
        let err = merge_cmap_gids(&mut x, ROBOTO, r, &GO).unwrap_err();
        assert!(err.is_decode_limit_exceeded(), "{err}");
    }

    #[test]
    fn width_array_blocks() {
        let text = |a: Array| String::from_utf8(Object::Array(a).pdf_string()).unwrap();
        let widths = [500, 500, 500, 600, 700, 1000, 800, 800];
        let all = calc_width_array(&widths, None);
        assert_eq!(text(all), "[0 2 500 3[600 700] 6 7 800]");
        let used = BTreeSet::from([0, 3, 4, 7]);
        let subset = calc_width_array(&widths, Some(&used));
        assert_eq!(text(subset), "[0[500] 3[600 700] 7[800]]");
        assert_eq!(text(calc_width_array(&widths, Some(&BTreeSet::new()))), "[0[500]]");
        assert!(calc_width_array(&[1000, 1000], None).is_empty());
    }

    #[test]
    fn font_facts_of_a_form_font() {
        assert_eq!(script_for_encoding(b"UniJIS-UTF16-H"), "HIRA");
        assert_eq!(script_for_encoding(b"Identity-H"), "");
        assert!(cjk("KORE", b"") && cjk("", b"zh") && !cjk("Latn", b"zh"));
        assert!(rtl(b"he") && !rtl(b"en"));

        let mut x = blank();
        let font = type0_font_dict(&mut x, ROBOTO, parity_random, &GO).unwrap();
        let d = dict(&mut x, font);
        assert_eq!(lang(&mut x, &d), Ok(Vec::new()));
        let mut fd = Dict::default();
        fd.set(b"Lang", Object::name("ar"));
        let mut d = Dict::default();
        d.set(b"FontDescriptor", Object::Dict(fd));
        assert_eq!(lang(&mut x, &d), Ok(b"ar".to_vec()));
        assert!(lang(&mut x, &Dict::default()).is_err());
    }
}
