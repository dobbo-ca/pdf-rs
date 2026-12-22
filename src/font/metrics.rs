//! `TTFLight` and its validation (Go: pkg/font/metrics.go:40-212).
//!
//! A Go `nil` map is not representable here: the maps are always present, so the "missing
//! character map", "missing ToUnicode map" and "missing Unicode planes map" errors of Go cannot
//! occur. The maps are ordered, so a validation error does not depend on a map's iteration order.

use super::invalid_data;
use crate::error::Error;
use crate::write::check;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

/// A TrueType font without its font file (Go `TTFLight`). Go's `int` is `i32` here: every value
/// is a table field of 16 bits, scaled by at most 1000.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TTFLight {
    /// name: NameID 6.
    pub postscript_name: String,
    /// OS/2: fsType.
    pub protected: bool,
    /// head: unitsPerEm.
    pub units_per_em: i32,
    /// OS/2: sTypoAscender.
    pub ascent: i32,
    /// OS/2: sTypoDescender.
    pub descent: i32,
    /// OS/2: sCapHeight.
    pub cap_height: i32,
    /// OS/2: fsFirstCharIndex.
    pub first_char: u16,
    /// OS/2: fsLastCharIndex.
    pub last_char: u16,
    /// OS/2: Unicode Character Range.
    pub unicode_range: [u32; 4],
    /// head: xMin (fontbox).
    pub ll_x: f64,
    /// head: yMin (fontbox).
    pub ll_y: f64,
    /// head: xMax (fontbox).
    pub ur_x: f64,
    /// head: yMax (fontbox).
    pub ur_y: f64,
    /// post: italicAngle.
    pub italic_angle: f64,
    /// post: isFixedPitch.
    pub fixed_pitch: bool,
    /// OS/2: fsSelection bit 5 (BOLD).
    pub bold: bool,
    /// hhea: numOfLongHorMetrics.
    pub hor_metrics_count: i32,
    /// maxp: numGlyphs.
    pub glyph_count: i32,
    /// hmtx: the advance width of each glyph, in glyph space (1000 units per em).
    pub glyph_widths: Vec<i32>,
    /// cmap: Unicode character to glyph index.
    pub chars: BTreeMap<u32, u16>,
    /// Glyph index to Unicode character.
    pub to_unicode: BTreeMap<u16, u32>,
    /// The used Unicode planes.
    pub planes: BTreeMap<i32, bool>,
}

fn validate_postscript_name(name: &str) -> Result<(), Error> {
    if name.is_empty() {
        return Err(invalid_data("missing PostScript name"));
    }
    let n = name.len();
    if n > 63 {
        return Err(invalid!("PostScript name length {n} exceeds 63"));
    }
    for (i, c) in name.bytes().enumerate() {
        if c <= 0x20 || c >= 0x7f || b"()<>[]{}/%".contains(&c) {
            return Err(invalid!(
                "PostScript name contains invalid byte {c:#x} at offset {i}"
            ));
        }
    }
    Ok(())
}

fn validate_metric_counts(fd: &TTFLight, cancel: &AtomicBool) -> Result<(), Error> {
    let (upem, count, hor) = (fd.units_per_em, fd.glyph_count, fd.hor_metrics_count);
    if !(16..=16384).contains(&upem) {
        return Err(invalid!("units per em {upem} outside 16..16384"));
    }
    if count <= 0 || count > i32::from(u16::MAX) {
        return Err(invalid!("glyph count {count} outside 1..65535"));
    }
    if hor <= 0 || hor > count {
        return Err(invalid!(
            "horizontal metrics count {hor} outside 1..{count}"
        ));
    }
    let widths = fd.glyph_widths.len();
    if i64::try_from(widths) != Ok(i64::from(count)) {
        return Err(invalid!("glyph width count {widths}, expected {count}"));
    }
    for (gid, &width) in fd.glyph_widths.iter().enumerate() {
        check(cancel)?;
        if !(0..=i32::from(u16::MAX)).contains(&width) {
            return Err(invalid!("glyph ID {gid} width {width} outside 0..65535"));
        }
    }
    Ok(())
}

fn validate_font_bounding_box(fd: &TTFLight) -> Result<(), Error> {
    let names = ["LLx", "LLy", "URx", "URy"];
    let values = [fd.ll_x, fd.ll_y, fd.ur_x, fd.ur_y];
    for (name, value) in names.into_iter().zip(values) {
        if !value.is_finite() {
            return Err(invalid!("font bounding box {name} is not finite"));
        }
    }
    if fd.ll_x >= fd.ur_x || fd.ll_y >= fd.ur_y {
        let (llx, lly, urx, ury) = (fd.ll_x, fd.ll_y, fd.ur_x, fd.ur_y);
        return Err(invalid!(
            "invalid font bounding box ({llx:.2}, {lly:.2}, {urx:.2}, {ury:.2})"
        ));
    }
    Ok(())
}

fn valid_unicode_scalar(r: u32) -> bool {
    r <= 0x10FFFF && !(0xD800..=0xDFFF).contains(&r)
}

fn validate_unicode_maps(fd: &TTFLight, cancel: &AtomicBool) -> Result<(), Error> {
    let (first, last) = (fd.first_char, fd.last_char);
    if first > last {
        return Err(invalid!(
            "first character {first} exceeds last character {last}"
        ));
    }
    let max_gid = i64::from(fd.glyph_count) - 1;
    for (&ch, &gid) in &fd.chars {
        check(cancel)?;
        if !valid_unicode_scalar(ch) {
            return Err(invalid!("character {ch:#x} is not a Unicode scalar value"));
        }
        if i32::from(gid) >= fd.glyph_count {
            return Err(invalid!(
                "character U+{ch:04X} maps to glyph ID {gid} outside 0..{max_gid}"
            ));
        }
    }
    for (&gid, &ch) in &fd.to_unicode {
        check(cancel)?;
        if i32::from(gid) >= fd.glyph_count {
            return Err(invalid!("ToUnicode glyph ID {gid} outside 0..{max_gid}"));
        }
        if !valid_unicode_scalar(ch) {
            return Err(invalid!(
                "ToUnicode glyph ID {gid} maps to non-scalar value {ch:#x}"
            ));
        }
    }
    Ok(())
}

fn has_plane(fd: &TTFLight, ch: u32) -> bool {
    let plane = (ch >> 16) as i32;
    fd.planes.get(&plane).copied().unwrap_or(false)
}

fn validate_unicode_planes(fd: &TTFLight, cancel: &AtomicBool) -> Result<(), Error> {
    if fd.planes.is_empty() {
        return Err(invalid_data("empty Unicode planes map"));
    }
    for (&plane, &used) in &fd.planes {
        check(cancel)?;
        if !(0..=16).contains(&plane) {
            return Err(invalid!("Unicode plane {plane} outside 0..16"));
        }
        if !used {
            return Err(invalid!("Unicode plane {plane} is marked unused"));
        }
    }
    for &ch in fd.chars.keys() {
        check(cancel)?;
        if !has_plane(fd, ch) {
            return Err(invalid!("character U+{ch:04X} has no Unicode plane entry"));
        }
    }
    for &ch in fd.to_unicode.values() {
        check(cancel)?;
        if !has_plane(fd, ch) {
            return Err(invalid!(
                "ToUnicode value U+{ch:04X} has no Unicode plane entry"
            ));
        }
    }
    Ok(())
}

/// `validateTTFLight`: the semantic invariants required for font embedding. `cancel` is checked
/// where Go's `checkCanceled` is (`ValidateTTFLight` passes a function that never fails).
pub(crate) fn validate_ttf_light(fd: &TTFLight, cancel: &AtomicBool) -> Result<(), Error> {
    check(cancel)?;
    validate_postscript_name(&fd.postscript_name)?;
    validate_metric_counts(fd, cancel)?;
    validate_font_bounding_box(fd)?;
    validate_unicode_maps(fd, cancel)?;
    validate_unicode_planes(fd, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> TTFLight {
        TTFLight {
            postscript_name: "Demo".into(),
            units_per_em: 1000,
            first_char: 0x41,
            last_char: 0x41,
            ll_x: -100.0,
            ll_y: -200.0,
            ur_x: 1000.0,
            ur_y: 800.0,
            hor_metrics_count: 2,
            glyph_count: 2,
            glyph_widths: vec![500, 600],
            chars: BTreeMap::from([(0x41, 1)]),
            to_unicode: BTreeMap::from([(1, 0x41)]),
            planes: BTreeMap::from([(0, true)]),
            ..TTFLight::default()
        }
    }

    /// `edit` applied to a valid font must fail with `want`, as invalid font data.
    fn reject(edit: impl FnOnce(&mut TTFLight), want: &str) {
        let mut fd = valid();
        edit(&mut fd);
        let err = validate_ttf_light(&fd, &AtomicBool::new(false)).err();
        let err = err.map(|e| e.to_string()).unwrap_or_default();
        assert!(err.contains(want), "want {want:?}, got {err:?}");
        assert!(err.ends_with("invalid font data"), "{err:?}");
    }

    /// `TestValidateTTFLightRejectsSemanticCorruption`, less its three `nil` map cases.
    #[test]
    fn validate_rejects_semantic_corruption() {
        let never = AtomicBool::new(false);
        assert_eq!(validate_ttf_light(&valid(), &never), Ok(()));
        reject(|f| f.postscript_name.clear(), "PostScript name");
        reject(|f| f.postscript_name = "Bad Name".into(), "PostScript name");
        reject(|f| f.postscript_name = "N".repeat(64), "name length 64");
        reject(|f| f.units_per_em = 0, "units per em");
        reject(|f| f.glyph_count = 0, "glyph count");
        reject(|f| f.hor_metrics_count = 0, "horizontal metrics count");
        reject(|f| f.glyph_widths.truncate(1), "glyph width count");
        reject(|f| f.glyph_widths[1] = -1, "glyph ID 1 width");
        reject(|f| f.glyph_widths[0] = 65536, "glyph ID 0 width");
        reject(|f| f.ur_x = f.ll_x, "font bounding box");
        reject(|f| f.ll_y = f64::NAN, "font bounding box LLy");
        reject(|f| f.first_char = 0x42, "first character");
        reject(|f| _ = f.chars.insert(0x41, 2), "character U+0041");
        reject(|f| _ = f.chars.insert(0x110000, 1), "Unicode scalar");
        reject(|f| _ = f.to_unicode.insert(2, 0x42), "ToUnicode glyph ID 2");
        reject(|f| _ = f.to_unicode.insert(1, 0xD800), "non-scalar");
        reject(|f| f.planes.clear(), "empty Unicode planes map");
        reject(|f| _ = f.planes.insert(17, true), "Unicode plane 17");
        reject(|f| _ = f.planes.insert(0, false), "marked unused");
        reject(
            |f| {
                f.chars.insert(0x10000, 1);
                f.to_unicode.insert(1, 0x10000);
            },
            "no Unicode plane entry",
        );
    }

    #[test]
    fn validate_honours_cancel() {
        let cancelled = AtomicBool::new(true);
        let result = validate_ttf_light(&valid(), &cancelled);
        assert_eq!(result, Err(Error::Cancelled));
    }
}
