//! The font of a field's appearance, from its `DA` and the fonts of the form (Go:
//! primitives/font.go, primitives/simpleFontEncoding.go, primitives/textField.go `locateDA`,
//! `fontAttrs` and `hasUTF`, form/fill.go `setupFillFonts`).
//!
//! Where Go takes the first font of a map in random order (a `FillFonts` key that is a prefix of
//! the one of the `DA` or the other way around, and the Roboto object of the document), this port
//! takes the first key in byte order and the lowest object number.

use super::field::Cx;
use super::layout::{decode_utf8_to_byte, prep_bytes};
use crate::error::Error;
use crate::font::ROBOTO;
use crate::font::dict;
use crate::font::repository::{is_core_font, is_user_font, supported_font};
use crate::model::XRefTable;
use crate::model::deref::type_name;
use crate::object::{Dict, Object, Ref};
use crate::optimize::font_name;
use crate::write::win_ansi_glyphs;
use std::collections::BTreeMap;

/// `simpleFontEncoding`: for each WinAnsi code the code of the font, or the name of the glyph
/// that the font's encoding has no code for.
type Encoding = Vec<Result<u8, &'static str>>;

/// The fonts of one fill: Go's `fonts` map and `XRefTable.FillFonts`.
pub(super) struct Fonts {
    /// The fonts that the appearances use, by name. `update_userfonts` completes the embedded
    /// ones.
    pub(super) used: BTreeMap<String, Ref>,
    /// The supported fonts of the form's default resources, by resource ID.
    fill: BTreeMap<Vec<u8>, Ref>,
    /// The Roboto subset that the document has, if optimization found one.
    roboto: Option<Ref>,
    random: fn(&mut [u8]) -> Result<(), Error>,
}

/// The font that an appearance is rendered with.
#[derive(Debug)]
pub(super) struct FontUse {
    /// The resource ID.
    pub(super) id: Vec<u8>,
    pub(super) name: String,
    pub(super) lang: Vec<u8>,
    pub(super) script: &'static str,
    pub(super) ind_ref: Ref,
}

/// `FormFont`.
#[derive(Debug)]
pub(super) struct FormFont {
    pub(super) font: FontUse,
    pub(super) size: f64,
    pub(super) col: [f32; 3],
    /// The font is one of the form's default resources.
    pub(super) fill_font: bool,
    encoding: Option<Encoding>,
}

/// `hasUTF`: whether `s` has a rune that a single byte does not hold.
pub(super) fn has_utf(s: &str) -> bool {
    s.chars().any(|c| c > '\u{ff}')
}

/// `ensureUTF8FormFont`: Roboto, from this fill, else the subset of the document, else new.
pub(super) fn ensure_utf8(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    fonts: &mut Fonts,
) -> Result<FontUse, Error> {
    let ind_ref = match fonts.used.get(ROBOTO).copied().or(fonts.roboto) {
        Some(r) => r,
        None => dict::type0_font_dict(x, ROBOTO, fonts.random, cx.cancel)
            .map_err(|e| e.context("font Roboto-Regular: ensure font dictionary: Type0 font"))?,
    };
    fonts.used.insert(ROBOTO.to_string(), ind_ref);
    Ok(FontUse {
        id: b"F0".to_vec(),
        name: ROBOTO.to_string(),
        lang: Vec::new(),
        script: "",
        ind_ref,
    })
}

/// `formFontEncoding`: the name of the encoding of `d` (or of its base) and, for a WinAnsi one
/// with differences, the mapping of the codes.
fn form_font_encoding(x: &mut XRefTable, d: &Dict) -> Result<(Vec<u8>, Option<Encoding>), Error> {
    let Some(o) = d.find(b"Encoding").cloned() else {
        return Ok((Vec::new(), None));
    };
    let o = x
        .dereference(&o)
        .map_err(|e| e.context("entry=Encoding"))?
        .clone();
    match o {
        Object::Name(n) => Ok((n, None)),
        Object::Dict(d) => {
            let (base, _) = x
                .dereference_name_entry(&d, b"BaseEncoding")
                .map_err(|e| e.context("BaseEncoding"))?;
            let base = base.unwrap_or_default();
            let differences = encoding_differences(x, &d)?;
            let encoding = new_encoding(&base, &differences);
            Ok((base, encoding))
        }
        other => Err(Error::Corrupt(format!(
            "entry=Encoding: expected name or encoding dictionary, got {}",
            type_name(&other)
        ))),
    }
}

/// `encodingDifferences`: the glyph names of the codes that `Differences` sets.
fn encoding_differences(x: &mut XRefTable, d: &Dict) -> Result<BTreeMap<u8, Vec<u8>>, Error> {
    let mut differences = BTreeMap::new();
    let Some(o) = d.find(b"Differences").cloned() else {
        return Ok(differences);
    };
    let a = x
        .dereference_array(&o)
        .map_err(|e| e.context("Differences"))?
        .cloned()
        .unwrap_or_default();
    let mut code = -1_i64;
    for (i, o) in a.iter().enumerate() {
        let o = x
            .dereference(o)
            .map_err(|e| e.context(format!("Differences[{i}]")))?;
        match o {
            Object::Integer(n) => {
                code = *n;
                if !(0..=255).contains(&code) {
                    return Err(Error::Corrupt(format!(
                        "Differences[{i}]: invalid character code {code}"
                    )));
                }
            }
            Object::Name(n) => {
                let Ok(c) = u8::try_from(code) else {
                    return Err(Error::Corrupt(format!(
                        "Differences[{i}]: missing character code"
                    )));
                };
                differences.insert(c, n.clone());
                code += 1;
            }
            other => {
                return Err(Error::Corrupt(format!(
                    "Differences[{i}]: expected integer or name, got {}",
                    type_name(other)
                )));
            }
        }
    }
    Ok(differences)
}

/// `newSimpleFontEncoding`.
fn new_encoding(base: &[u8], differences: &BTreeMap<u8, Vec<u8>>) -> Option<Encoding> {
    if base != b"WinAnsiEncoding" || differences.is_empty() {
        return None;
    }
    let mut effective: [&[u8]; 256] = [b""; 256];
    for &(code, name) in win_ansi_glyphs() {
        effective[usize::from(code)] = name.as_bytes();
    }
    for (&code, name) in differences {
        effective[usize::from(code)] = name;
    }
    let mut codes = BTreeMap::new();
    for (code, name) in (0..=u8::MAX).zip(effective) {
        if !name.is_empty() {
            codes.entry(name).or_insert(code);
        }
    }
    let mut encoding: Vec<_> = (0..=u8::MAX).map(Ok).collect();
    for &(code, name) in win_ansi_glyphs() {
        let at = usize::from(code);
        if effective[at] != name.as_bytes() {
            encoding[at] = codes.get(name.as_bytes()).copied().ok_or(name);
        }
    }
    Some(encoding)
}

/// `FormFontDetails`: the name, language and script of the font `r`, all empty for a null one.
fn form_font_details(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    r: Ref,
) -> Result<(String, Vec<u8>, &'static str), Error> {
    cx.check()?;
    let Some(d) = x.dereference_dict_ref(r)?.cloned() else {
        return Ok(Default::default());
    };
    let (_, name) = font_name::name(x, &d, r.num)?;
    let name = String::from_utf8_lossy(&name).into_owned();
    let user_font = is_user_font(&name, cx.cancel)
        .map_err(|e| e.context(format!("font {name}: load metrics")))?;
    let lang = if user_font {
        dict::lang(x, &d)?
    } else {
        Vec::new()
    };
    let (encoding, _) =
        form_font_encoding(x, &d).map_err(|e| e.context(format!("font {name} Encoding")))?;
    Ok((name, lang, dict::script_for_encoding(&encoding)))
}

/// `formFontIndRef`: the form font of the resource `id`, else one whose ID starts with `id` or
/// the other way around.
fn form_font_ind_ref(fill: &BTreeMap<Vec<u8>, Ref>, id: &[u8]) -> Option<Ref> {
    let similar = fill
        .iter()
        .find(|(k, _)| k.starts_with(id) || id.starts_with(k));
    fill.get(id).or(similar.map(|(_, r)| r)).copied()
}

/// `setupFillFonts`: registers the supported fonts of the form's default resources.
pub(super) fn setup_fill_fonts(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    cx.check()?;
    let d = font_name::form_font_res_dict(x).map_err(|e| e.context("AcroForm DR Font"))?;
    let Some(d) = d else {
        return Ok(());
    };
    for (k, v) in d.iter() {
        cx.check()?;
        let key = String::from_utf8_lossy(k);
        let Object::Ref(r) = *v else {
            return Err(Error::Corrupt(format!(
                "form font resource {key:?}: expected indirect reference, got {}",
                type_name(v)
            )));
        };
        let (name, _, _) = form_font_details(x, cx, r)
            .map_err(|e| e.context(format!("form font resource {key:?} obj#{}", r.num)))?;
        let supported = supported_font(&name, cx.cancel)
            .map_err(|e| e.context(format!("form font resource {key:?}: load metrics")))?;
        if supported {
            fonts.fill.insert(k.clone(), r);
        }
    }
    Ok(())
}

/// `strconv.ParseFloat` of a font size, 12 for 0.
fn font_size(s: &str) -> Result<f64, Error> {
    let bad = |what: &str| Error::Corrupt(format!("strconv.ParseFloat: parsing {s:?}: {what}"));
    let size: f64 = s.parse().map_err(|_| bad("invalid syntax"))?;
    if size.is_infinite() && !s.to_ascii_lowercase().contains("inf") {
        return Err(bad("value out of range"));
    }
    Ok(if size == 0.0 { 12.0 } else { size })
}

/// `fontFromDA`: the resource ID, the size and the colour of the default appearance `s`.
fn font_from_da(s: &str) -> Result<(Vec<u8>, f64, [f32; 3]), Error> {
    let da: Vec<&str> = s.split_whitespace().collect();
    // The operand `back` places before operator `i`.
    let operand = |i: usize, back: usize| {
        let o = i.checked_sub(back).and_then(|j| da.get(j));
        o.copied()
            .ok_or(Error::Panic("index out of range in fontFromDA"))
    };
    let number = |i: usize, back: usize| operand(i, back).map(|s| s.parse::<f32>().unwrap_or(0.0));
    let (mut id, mut size, mut col) = (Vec::new(), 0.0, [0.0; 3]);
    for (i, &op) in da.iter().enumerate() {
        match op {
            "Tf" => {
                let name = operand(i, 2)?.as_bytes();
                id = name.get(1..).unwrap_or_default().to_vec();
                size = font_size(operand(i, 1)?)?;
            }
            "rg" => col = [number(i, 3)?, number(i, 2)?, number(i, 1)?],
            "g" => col = [number(i, 1)?; 3],
            _ => {}
        }
    }
    Ok((id, size, col))
}

/// `locateDA`: the `DA` of the field, else the inherited one, else the form's.
fn locate_da(x: &mut XRefTable, d: &Dict, inherited: Option<&str>) -> Result<String, Error> {
    let (s, _) = x
        .dereference_string_entry(d, b"DA")
        .map_err(|e| e.context("field entry DA"))?;
    if let Some(s) = s {
        return Ok(s);
    }
    if let Some(s) = inherited {
        return Ok(s.to_string());
    }
    let mut form = Dict::default();
    if let Some(o) = x.form.as_ref().and_then(|f| f.find(b"DA")) {
        form.set(b"DA", o.clone());
    }
    let (s, _) = x
        .dereference_string_entry(&form, b"DA")
        .map_err(|e| e.context("form entry DA"))?;
    s.ok_or_else(|| Error::Corrupt("missing \"DA\"".to_string()))
}

impl Fonts {
    pub(super) fn new(roboto: Option<i64>, random: fn(&mut [u8]) -> Result<(), Error>) -> Fonts {
        Fonts {
            used: BTreeMap::new(),
            fill: BTreeMap::new(),
            roboto: roboto.map(|num| Ref { num, generation: 0 }),
            random,
        }
    }

    /// `extractFormFontDetails`: the form font `id`, Roboto if the form has none.
    fn extract(&mut self, x: &mut XRefTable, cx: &Cx<'_>, id: Vec<u8>) -> Result<FontUse, Error> {
        let found = (!id.is_empty())
            .then(|| form_font_ind_ref(&self.fill, &id))
            .flatten();
        let Some(ind_ref) = found else {
            return ensure_utf8(x, cx, self);
        };
        let (name, lang, script) = form_font_details(x, cx, ind_ref)?;
        if name.is_empty() {
            return Err(Error::Corrupt(format!(
                "unable to detect fontName for: {}",
                String::from_utf8_lossy(&id)
            )));
        }
        Ok(FontUse {
            id,
            name,
            lang,
            script,
            ind_ref,
        })
    }

    /// `calcFontDetailsFromDA`: the font of the widget `d`. `need_utf8` replaces a core font
    /// with Roboto.
    pub(super) fn calc(
        &mut self,
        x: &mut XRefTable,
        cx: &Cx<'_>,
        d: &Dict,
        inherited: Option<&str>,
        need_utf8: bool,
    ) -> Result<FormFont, Error> {
        let (id, size, col) = font_from_da(&locate_da(x, d, inherited)?)?;
        let mut fill_font = form_font_ind_ref(&self.fill, &id).is_some();
        let mut font = self.extract(x, cx, id)?;
        if need_utf8 && is_core_font(&font.name) {
            font = ensure_utf8(x, cx, self)?;
            fill_font = false;
        }
        FormFont::new(x, font, size, col, fill_font)
    }

    /// The font of the refresh of a text field whose appearance has the font resources `fd`:
    /// `locateDA`, `fontFromDA` and `fontAttrs`. The flag says that `fd` lacks the font.
    pub(super) fn refresh(
        &mut self,
        x: &mut XRefTable,
        cx: &Cx<'_>,
        d: &Dict,
        inherited: Option<&str>,
        fd: &Dict,
        text: &str,
    ) -> Result<(FormFont, bool), Error> {
        let (id, size, col) = font_from_da(&locate_da(x, d, inherited)?)?;
        let (font, added) = self.attrs(x, cx, fd, id, text)?;
        let fill_font = form_font_ind_ref(&self.fill, &font.id).is_some();
        Ok((FormFont::new(x, font, size, col, fill_font)?, added))
    }

    /// `fontAttrs`: the font `id` of `fd` if it can show `text`, else Roboto.
    fn attrs(
        &mut self,
        x: &mut XRefTable,
        cx: &Cx<'_>,
        fd: &Dict,
        id: Vec<u8>,
        text: &str,
    ) -> Result<(FontUse, bool), Error> {
        if let Some(ind_ref) = fd.indirect_ref_entry(&id)
            && let Some(d) = x.dereference_dict_ref(ind_ref)?.cloned()
        {
            let (prefix, name) = font_name::name(x, &d, ind_ref.num)?;
            let name = String::from_utf8_lossy(&name).into_owned();
            let supported = supported_font(&name, cx.cancel)
                .map_err(|e| e.context(format!("font {name}: load metrics")))?;
            if supported && !(prefix.is_empty() && has_utf(text)) {
                self.used.insert(name.clone(), ind_ref);
                let font = FontUse {
                    id,
                    name,
                    lang: Vec::new(),
                    script: "",
                    ind_ref,
                };
                return Ok((font, false));
            }
        }
        Ok((ensure_utf8(x, cx, self)?, true))
    }
}

impl FormFont {
    /// The font with `applyFormFontEncoding`: a core font of the form keeps its encoding.
    pub(super) fn new(
        x: &mut XRefTable,
        font: FontUse,
        size: f64,
        col: [f32; 3],
        fill_font: bool,
    ) -> Result<FormFont, Error> {
        let mut encoding = None;
        if fill_font && is_core_font(&font.name) {
            let msg = || format!("font {} Encoding", font.name);
            let d = x
                .dereference_dict_ref(font.ind_ref)
                .map_err(|e| e.context(msg()))?
                .cloned()
                .unwrap_or_default();
            encoding = form_font_encoding(x, &d).map_err(|e| e.context(msg()))?.1;
        }
        Ok(FormFont {
            font,
            size,
            col,
            fill_font,
            encoding,
        })
    }

    /// `RTL`. The scripts of a form font are CJK ones, so the language decides.
    pub(super) fn rtl(&self) -> bool {
        matches!(self.font.lang.as_slice(), b"ar" | b"fa" | b"he")
    }

    /// `prepareBytes`: the body of the string literal that shows `s`.
    pub(super) fn prepare_bytes(
        &self,
        x: &mut XRefTable,
        cx: &Cx<'_>,
        s: &[u8],
        embed: bool,
        rtl: bool,
    ) -> Result<Vec<u8>, Error> {
        let name = &self.font.name;
        let mut s = match std::str::from_utf8(s) {
            Ok(text) if is_core_font(name) => decode_utf8_to_byte(text),
            _ => s.to_vec(),
        };
        if let Some(encoding) = &self.encoding {
            for b in &mut s {
                *b = encoding[usize::from(*b)].map_err(|glyph| {
                    Error::Corrupt(format!("glyph {glyph:?} unavailable in form font encoding"))
                })?;
            }
        }
        prep_bytes(x, &s, name, embed, rtl, self.fill_font, cx.cancel)
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;

    #[test]
    fn default_appearances() {
        let parse = |s| font_from_da(s).unwrap();
        assert_eq!(parse("/Helv 0 Tf 1 0 0.5 rg"), (b"Helv".to_vec(), 12.0, [1.0, 0.0, 0.5]));
        assert_eq!(parse("0.5 g /F1 9.5 Tf"), (b"F1".to_vec(), 9.5, [0.5; 3]));
        assert_eq!(parse("0 g"), (Vec::new(), 0.0, [0.0; 3]));
        for s in ["12 Tf", "1 rg", "g"] {
            assert!(matches!(font_from_da(s), Err(Error::Panic(_))), "{s}");
        }
        for s in ["/F1 x Tf", "/F1 1e999 Tf"] {
            assert!(matches!(font_from_da(s), Err(Error::Corrupt(_))), "{s}");
        }
    }

    /// A difference moves a WinAnsi glyph; a glyph that lost its code is an error.
    #[test]
    fn encoding_with_differences() {
        assert_eq!(new_encoding(b"WinAnsiEncoding", &BTreeMap::new()), None);
        let differences = BTreeMap::from([(b'a', b"b".to_vec()), (b'b', b"a".to_vec())]);
        assert_eq!(new_encoding(b"MacRomanEncoding", &differences), None);
        let e = new_encoding(b"WinAnsiEncoding", &differences).unwrap();
        assert_eq!((e[usize::from(b'a')], e[usize::from(b'b')], e[0x41]), (Ok(b'b'), Ok(b'a'), Ok(0x41)));
        let lost = BTreeMap::from([(b'a', b"b".to_vec())]);
        let e = new_encoding(b"WinAnsiEncoding", &lost).unwrap();
        assert_eq!(e[usize::from(b'a')], Err("a"));
    }
}
