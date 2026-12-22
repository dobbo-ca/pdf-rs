//! Metrics of the core fonts and of the installed font (Go: pkg/font/repository.go, and the unit
//! conversions of metrics.go). Go has one `Repository` per font directory; here there is one,
//! [`super::repository()`], so its methods are functions. `UserFont` returns a shared reference
//! instead of Go's clone.

use super::{TTFLight, repository};
use crate::error::Error;
use crate::ledger::{Bytes, Mem};
use crate::object::Rect;
use crate::write::{check, core_font_bbox, core_font_char_width};
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

/// The runes Go's `range` yields over a string of bytes `s`: U+FFFD for each invalid byte.
pub(crate) fn go_runes(s: &[u8]) -> impl Iterator<Item = char> {
    s.utf8_chunks().flat_map(|c| {
        let bad = std::iter::repeat_n(char::REPLACEMENT_CHARACTER, c.invalid().len());
        c.valid().chars().chain(bad)
    })
}

/// `UserSpaceUnitsFloat`.
pub fn user_space_units(glyph_space_units: f64, font_scaling_factor: f64) -> f64 {
    glyph_space_units / 1000.0 * font_scaling_factor
}

/// `fontScalingFactor`.
fn font_scaling_factor(glyph_space_units: f64, user_space_units: f64) -> i64 {
    (user_space_units / glyph_space_units * 1000.0).round() as i64
}

/// `IsCoreFont`: one of the 14 standard fonts.
pub fn is_core_font(font_name: &str) -> bool {
    core_font_bbox(font_name.as_bytes()).is_some()
}

/// The metrics of the installed font `font_name`, if any (`userFont`, `UserFont`).
pub fn user_font(font_name: &str) -> Option<&'static TTFLight> {
    Some(&repository()?.user_font(font_name)?.light)
}

fn unknown_font(font_name: &str, what: &str) -> Error {
    Error::Corrupt(format!("font {font_name}: {what}: unknown font"))
}

/// `Read`: the installed font file of `font_name`.
pub fn read(font_name: &str, cancel: &AtomicBool) -> Result<&'static [u8], Error> {
    check(cancel)?;
    match repository().and_then(|r| r.user_font(font_name)) {
        Some(font) => Ok(&font.font_file),
        None => Err(unknown_font(font_name, "read")),
    }
}

/// `Subset`: the font file of `font_name` cut down to the glyphs `used`.
pub fn subset(
    font_name: &str,
    used: &BTreeSet<u16>,
    mem: &Mem,
    cancel: &AtomicBool,
) -> Result<Bytes, Error> {
    let font_file = read(font_name, cancel)?;
    super::subset(font_file, used, mem, cancel)
        .map_err(|e| e.context(format!("subset font {font_name}")))
}

/// `BoundingBox`: the font box of `font_name`, in glyph space.
pub fn bounding_box(font_name: &str, cancel: &AtomicBool) -> Result<Rect, Error> {
    check(cancel)?;
    if let Some([llx, lly, urx, ury]) = core_font_bbox(font_name.as_bytes()) {
        return Ok(Rect::new(llx, lly, urx, ury));
    }
    let f = user_font(font_name).ok_or_else(|| unknown_font(font_name, "metrics not found"))?;
    Ok(Rect::new(f.ll_x, f.ll_y, f.ur_x, f.ur_y))
}

/// `charWidth` of a user font, in glyph space.
fn user_char_width(font_name: &str, ch: char) -> Result<i64, Error> {
    let font = user_font(font_name).ok_or_else(|| unknown_font(font_name, "metrics not found"))?;
    let ch = u32::from(ch);
    let gid = font.chars.get(&ch).copied().unwrap_or(0);
    match font.glyph_widths.get(usize::from(gid)) {
        Some(&w) => Ok(i64::from(w)),
        None => Err(Error::Corrupt(format!(
            "font {font_name}: character U+{ch:04X} maps to glyph ID {gid} outside width table"
        ))),
    }
}

/// `glyphSpaceWidth`: a core font measures bytes, a user font runes.
fn glyph_space_width(text: &[u8], font_name: &str, cancel: &AtomicBool) -> Result<i64, Error> {
    check(cancel)?;
    let mut width = 0i64;
    if is_core_font(font_name) {
        for &b in text {
            check(cancel)?;
            width = width.saturating_add(core_font_char_width(font_name.as_bytes(), b));
        }
    } else {
        for ch in go_runes(text) {
            check(cancel)?;
            width = width.saturating_add(user_char_width(font_name, ch)?);
        }
    }
    Ok(width)
}

/// `TextWidth`: the width of `text` in user space.
pub fn text_width(
    text: &[u8],
    font_name: &str,
    font_size: f64,
    cancel: &AtomicBool,
) -> Result<f64, Error> {
    let width = glyph_space_width(text, font_name, cancel)?;
    Ok(user_space_units(width as f64, font_size))
}

/// `TextBoundingBox`: the box of `text` positioned at the origin.
pub fn text_bounding_box(
    text: &[u8],
    font_name: &str,
    font_size: f64,
    cancel: &AtomicBool,
) -> Result<Rect, Error> {
    let width = text_width(text, font_name, font_size, cancel)?;
    let fbb = bounding_box(font_name, cancel)?;
    let height = user_space_units(fbb.height(), font_size);
    let y = -user_space_units(-fbb.ll.y, font_size).ceil();
    Ok(Rect::new(0.0, y, width, y + height))
}

/// `Size`: the font size that fits `text` into `width`.
pub fn size(text: &[u8], font_name: &str, width: f64, cancel: &AtomicBool) -> Result<i64, Error> {
    let glyph_width = glyph_space_width(text, font_name, cancel)?;
    Ok(font_scaling_factor(glyph_width as f64, width))
}

/// `IsUserFont`.
pub fn is_user_font(font_name: &str, cancel: &AtomicBool) -> Result<bool, Error> {
    check(cancel)?;
    Ok(!is_core_font(font_name) && user_font(font_name).is_some())
}

/// `SupportedFont`: a core font or an installed one.
pub fn supported_font(font_name: &str, cancel: &AtomicBool) -> Result<bool, Error> {
    check(cancel)?;
    Ok(is_core_font(font_name) || user_font(font_name).is_some())
}

/// `GlyphIDs`: the glyphs of the runes of `text` that the font has, or `None` for an unknown
/// font.
pub fn glyph_ids(
    text: &[u8],
    font_name: &str,
    cancel: &AtomicBool,
) -> Result<Option<Vec<u16>>, Error> {
    check(cancel)?;
    let Some(font) = user_font(font_name) else {
        return Ok(None);
    };
    let mut gids = Vec::new();
    gids.try_reserve(text.len())?;
    for ch in go_runes(text) {
        check(cancel)?;
        if let Some(&gid) = font.chars.get(&u32::from(ch)) {
            gids.push(gid);
        }
    }
    Ok(Some(gids))
}

/// `pkg/font/repository_test.go`, over the embedded Roboto.
#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::super::ROBOTO;
    use super::*;

    static GO: AtomicBool = AtomicBool::new(false);

    /// `TestStatelessRepositoryUsesCoreFontsOnly`.
    #[test]
    fn core_and_unknown_fonts() {
        assert_eq!(supported_font("Helvetica", &GO), Ok(true));
        assert_eq!(is_user_font("Helvetica", &GO), Ok(false));
        assert_eq!(is_user_font("CachedElsewhere", &GO), Ok(false));
        let err = read("CachedElsewhere", &GO).unwrap_err();
        assert!(err.to_string().ends_with("unknown font"), "{err}");
        let bb = text_bounding_box(b"text", "Helvetica", 12.0, &GO).unwrap();
        assert!(bb.width() > 0.0 && bb.height() > 0.0);
        let err = text_bounding_box(b"text", "CachedElsewhere", 12.0, &GO).unwrap_err();
        assert!(err.to_string().ends_with("unknown font"), "{err}");
    }

    /// `TestRepositoryGlyphIDs`: runes without a glyph are left out.
    #[test]
    fn roboto_glyph_ids() {
        let gids = glyph_ids("AB\u{4e00}A".as_bytes(), ROBOTO, &GO).unwrap().unwrap();
        assert_eq!(gids.len(), 3);
        assert_eq!(gids[0], gids[2]);
        assert_eq!(glyph_ids(b"A", "Helvetica", &GO), Ok(None));
    }

    #[test]
    fn widths_and_size() {
        // Helvetica 'A' is 667; an unmapped code counts 1000.
        assert_eq!(glyph_space_width(b"A\x81", "Helvetica", &GO), Ok(1667));
        assert_eq!(text_width(b"A", "Helvetica", 1000.0, &GO), Ok(667.0));
        assert_eq!(size(b"A", "Helvetica", 6.67, &GO), Ok(10));
        assert!(text_width(b"A", ROBOTO, 12.0, &GO).unwrap() > 0.0);
    }

    #[test]
    fn invalid_utf8_is_one_rune_per_byte() {
        let runes: String = go_runes(b"a\xe4\xb8z").collect();
        assert_eq!(runes, "a\u{fffd}\u{fffd}z");
    }

    #[test]
    fn cancel_is_honoured() {
        let stop = AtomicBool::new(true);
        assert_eq!(glyph_ids(b"A", ROBOTO, &stop), Err(Error::Cancelled));
        assert_eq!(bounding_box("Helvetica", &stop).err(), Some(Error::Cancelled));
        assert_eq!(read(ROBOTO, &stop).err(), Some(Error::Cancelled));
    }
}
