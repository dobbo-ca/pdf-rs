//! The appearance streams of text and date fields (Go: primitives/textField.go
//! `NewTextField`, `renderN` and `EnsureTextFieldAP`, primitives/dateField.go the same for a
//! date field, primitives/listBox.go `NewForm` and `updateForm`), and what those of the choice
//! fields (`ap_choice.rs`) share with them.

use super::da::{FontUse, Fonts, FormFont, has_utf};
use super::field::Cx;
use super::layout::{
    aligned_field_text_x, decode_utf8_to_byte, font_line_metrics, font_size_for_line_height,
    format_font_size, word_wrap,
};
use crate::annotation::rect_for_array;
use crate::error::Error;
use crate::font::dict;
use crate::font::repository::{go_runes, is_core_font, supported_font, text_bounding_box};
use crate::model::{EntryObject, XRefTable};
use crate::object::{Dict, Object, Ref, StreamDict};

/// The most bytes of one appearance stream (Go has no cap). A wrapped value has one operator
/// group per line, and a huge font size makes each of them long.
const MAX_AP_BYTES: usize = 16 << 20;

/// What a fill gives an appearance.
#[derive(Debug, Clone, Copy)]
pub(super) struct Input<'a> {
    pub(super) value: &'a str,
    /// The `DA` of the field, which a widget without one inherits.
    pub(super) da: Option<&'a str>,
    pub(super) multiline: bool,
    pub(super) comb: bool,
    /// The `MaxLen` of the field, 0 for none.
    pub(super) max_len: i64,
}

/// What a widget dictionary says of its appearance.
pub(super) struct Widget {
    pub(super) width: f64,
    pub(super) height: f64,
    /// `Q`: 0 left, 1 centre, 2 right.
    pub(super) align: i64,
    background: Option<[f32; 3]>,
    /// Black where the border width is 0.
    border: [f32; 3],
    pub(super) border_width: f64,
}

/// Go's `%.*f`.
fn fixed(v: f64, precision: usize) -> String {
    match v {
        f64::INFINITY => "+Inf".to_string(),
        f64::NEG_INFINITY => "-Inf".to_string(),
        _ => format!("{v:.precision$}"),
    }
}

pub(super) fn f2(v: f64) -> String {
    fixed(v, 2)
}

/// The three components of a colour.
pub(super) fn rgb(c: [f32; 3]) -> String {
    c.map(|v| f2(f64::from(v))).join(" ")
}

pub(super) fn put(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
}

pub(super) fn check_size(buf: &[u8]) -> Result<(), Error> {
    if buf.len() > MAX_AP_BYTES {
        return Err(Error::Corrupt(
            "appearance stream exceeds 16 MiB".to_string(),
        ));
    }
    Ok(())
}

/// Shows the string literal body `s` at the offset `(x, y)`.
pub(super) fn show(buf: &mut Vec<u8>, x: f64, y: f64, s: &[u8]) {
    put(buf, &format!("{} {} Td (", f2(x), f2(y)));
    buf.extend_from_slice(s);
    put(buf, ") Tj ");
}

/// Selects the font, and its colour for stroke and fill.
pub(super) fn set_font(buf: &mut Vec<u8>, f: &FormFont) {
    put(buf, "/");
    buf.extend_from_slice(&f.font.id);
    let col = rgb(f.col);
    let size = format_font_size(f.size);
    put(buf, &format!(" {size} Tf {col} RG {col} rg "));
}

impl Widget {
    /// The border rectangle, stroked with a line of `line_width`.
    pub(super) fn stroke(&self, buf: &mut Vec<u8>, line_width: f64) {
        let bw = self.border_width;
        let (half, w, h) = (f2(bw / 2.0), f2(self.width - bw), f2(self.height - bw));
        let (col, line) = (rgb(self.border), f2(line_width));
        put(
            buf,
            &format!("{col} RG {line} w {half} {half} {w} {h} re s "),
        );
    }

    /// `renderBackground`. A choice field strokes the border even if it has no width
    /// (`always_stroke`).
    pub(super) fn background(&self, buf: &mut Vec<u8>, always_stroke: bool) {
        let stroke = always_stroke || self.border_width > 0.0;
        if self.background.is_none() && !stroke {
            return;
        }
        put(buf, "q ");
        if let Some(bg) = self.background {
            let (col, w, h) = (rgb(bg), f2(self.width), f2(self.height));
            put(buf, &format!("{col} rg 0 0 {w} {h} re f "));
        }
        if stroke {
            self.stroke(buf, self.border_width);
        }
        put(buf, "Q ");
    }

    /// The border that is stroked over the text.
    pub(super) fn border(&self, buf: &mut Vec<u8>) {
        if self.border_width > 0.0 {
            put(buf, "q ");
            self.stroke(buf, self.border_width - 1.0);
            put(buf, "Q ");
        }
    }

    /// The clipping path of the text.
    fn clip(&self, buf: &mut Vec<u8>) {
        let (w, h) = (fixed(self.width - 2.0, 1), fixed(self.height - 2.0, 1));
        put(buf, &format!("1 1 {w} {h} re W n "));
    }
}

/// The width and height of the `Rect` of `d`. Go drops the errors of the dereference.
fn rect_size(x: &mut XRefTable, d: &Dict) -> Result<(f64, f64), Error> {
    let a = match d.find(b"Rect") {
        Some(o) => x.dereference_array(o).ok().flatten().cloned(),
        None => None,
    };
    let r = rect_for_array(x, &a.unwrap_or_default())?;
    Ok((r.width(), r.height()))
}

/// `calcMKColor`: the colour `key` of `mk`, if it has three components.
fn mk_color(x: &mut XRefTable, mk: &Dict, key: &str) -> Result<Option<[f32; 3]>, Error> {
    let Some(o) = mk.find(key.as_bytes()) else {
        return Ok(None);
    };
    let a = x
        .dereference_array(o)
        .map_err(|e| e.context(format!("widget MK.{key}")))?
        .cloned()
        .unwrap_or_default();
    let [r, g, b] = a.as_slice() else {
        return Ok(None);
    };
    let mut rgb = [0.0; 3];
    for (i, (to, o)) in rgb.iter_mut().zip([r, g, b]).enumerate() {
        *to = x
            .dereference_number(o)
            .map_err(|e| e.context(format!("widget MK.{key}[{i}]")))? as f32;
    }
    Ok(Some(rgb))
}

/// `Q`, `MK` and `Border` of the widget `d` of the given size.
fn widget(x: &mut XRefTable, d: &Dict, (width, height): (f64, f64)) -> Result<Widget, Error> {
    let (align, _) = x.dereference_integer_entry(d, b"Q")?;
    let (mut background, mut border) = (None, None);
    if let Some(o) = d.find(b"MK") {
        let mk = x.dereference_dict(o)?.filter(|mk| !mk.is_empty()).cloned();
        if let Some(mk) = mk {
            background = mk_color(x, &mk, "BG")?;
            border = mk_color(x, &mk, "BC")?;
        }
    }
    let mut border_width = 0;
    if let Some(o) = d.find(b"Border") {
        let a = x
            .dereference_array(o)
            .map_err(|e| e.context("widget Border"))?
            .cloned()
            .unwrap_or_default();
        if let [_, _, w] = a.as_slice() {
            border_width = x
                .dereference_number(w)
                .map_err(|e| e.context("widget Border[2]"))? as i64;
        }
    }
    // Go's `Border.calc`: a border without a colour or a width is a black one of width 0.
    if border.is_none() || border_width <= 0 {
        (border, border_width) = (None, 0);
    }
    Ok(Widget {
        width,
        height,
        align: align.unwrap_or(0),
        background,
        border: border.unwrap_or_default(),
        border_width: border_width as f64,
    })
}

/// `textFieldLines`: the lines of the value, in WinAnsi codes for a core font. Wrapping turns
/// the bytes that are no UTF-8 into U+FFFD, as Go's does.
fn text_lines(
    cx: &Cx<'_>,
    f: &FormFont,
    input: &Input<'_>,
    width: f64,
) -> Result<Vec<Vec<u8>>, Error> {
    let core = is_core_font(&f.font.name);
    let bytes = |s: &str| {
        if core {
            decode_utf8_to_byte(s)
        } else {
            s.as_bytes().to_vec()
        }
    };
    if !input.multiline {
        let s = input.value.replace("\\n", "\n").replace('\n', " ");
        return Ok(vec![bytes(&s)]);
    }
    let s = bytes(input.value);
    if s.is_empty() || width <= 0.0 {
        return Ok(vec![s]);
    }
    let s: String = go_runes(&s).collect();
    let lines = word_wrap(&s, &f.font.name, f.size, width, cx.cancel)?;
    Ok(lines.into_iter().map(String::into_bytes).collect())
}

/// The text operators of one line of `renderLines`, at the height `y`.
fn line_ops(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &FormFont,
    input: &Input<'_>,
    line: &[u8],
    mut y: f64,
) -> Result<Vec<u8>, Error> {
    let bb = text_bounding_box(line, &f.font.name, f.size, cx.cancel)?;
    let embed = !dict::cjk(f.font.script, &f.font.lang);
    let mut ops = Vec::new();
    if !(input.comb && input.max_len > 0 && w.align == 0) {
        let s = f.prepare_bytes(x, cx, line, embed, f.rtl())?;
        let at = aligned_field_text_x(w.align, w.width, bb.width(), w.border_width);
        show(&mut ops, at, y, &s);
        return Ok(ops);
    }
    // `renderCombLine`.
    let mut runes: Vec<char> = go_runes(line).collect();
    if f.rtl() {
        runes.reverse();
    }
    let dx = w.width / input.max_len as f64;
    let mut at = 0.5;
    let limit = usize::try_from(input.max_len).unwrap_or(usize::MAX);
    for (j, r) in runes.into_iter().take(limit).enumerate() {
        cx.check()?;
        let s = f
            .prepare_bytes(x, cx, r.encode_utf8(&mut [0; 4]).as_bytes(), embed, false)
            .map_err(|e| e.context(format!("comb character {}", j + 1)))?;
        show(&mut ops, at, y, &s);
        (at, y) = (dx, 0.0);
        check_size(&ops)?;
    }
    Ok(ops)
}

/// `TextField.renderN`.
fn render_text(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &mut FormFont,
    input: &Input<'_>,
) -> Result<Vec<u8>, Error> {
    let context = |e: Error| e.context("text field text");
    let mut buf = Vec::new();
    w.background(&mut buf, false);
    if !input.multiline && f.size > w.height {
        f.size = font_size_for_line_height(&f.font.name, w.height, cx.cancel).map_err(context)?;
    }
    let width = w.width - 2.0 * w.border_width;
    let lines = text_lines(cx, f, input, width).map_err(context)?;
    put(&mut buf, "/Tx BMC ");
    let (lh, descent) = font_line_metrics(&f.font.name, f.size, cx.cancel).map_err(context)?;
    let mut y = if input.multiline {
        w.height - lh
    } else {
        (w.height - lh) / 2.0 + descent
    };
    if !lines.is_empty() {
        put(&mut buf, "q ");
        w.clip(&mut buf);
    }
    for (i, line) in lines.iter().enumerate() {
        cx.check()?;
        let ops = line_ops(x, cx, w, f, input, line, y)
            .map_err(|e| context(e.context(format!("line {}", i + 1))))?;
        put(&mut buf, "BT ");
        if i == 0 {
            set_font(&mut buf, f);
        }
        buf.extend_from_slice(&ops);
        put(&mut buf, "ET ");
        check_size(&buf)?;
        y -= lh;
    }
    if !lines.is_empty() {
        put(&mut buf, "Q ");
    }
    put(&mut buf, "EMC ");
    w.border(&mut buf);
    Ok(buf)
}

/// `DateField.renderN`.
fn render_date(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &mut FormFont,
    value: &str,
) -> Result<Vec<u8>, Error> {
    let context = |e: Error| e.context("date field text");
    let mut buf = Vec::new();
    w.background(&mut buf, false);
    put(&mut buf, "/Tx BMC q ");
    w.clip(&mut buf);
    if f.size > w.height {
        f.size = font_size_for_line_height(&f.font.name, w.height, cx.cancel).map_err(context)?;
    }
    let value = value.as_bytes();
    let bb = text_bounding_box(value, &f.font.name, f.size, cx.cancel).map_err(context)?;
    let s = f
        .prepare_bytes(x, cx, value, true, false)
        .map_err(context)?;
    let at = aligned_field_text_x(w.align, w.width, bb.width(), w.border_width);
    let (lh, descent) = font_line_metrics(&f.font.name, f.size, cx.cancel).map_err(context)?;
    put(&mut buf, "BT ");
    set_font(&mut buf, f);
    show(&mut buf, at, (w.height - lh) / 2.0 + descent, &s);
    put(&mut buf, "ET Q EMC ");
    w.border(&mut buf);
    check_size(&buf)?;
    Ok(buf)
}

/// `NewForm`: a new form XObject that shows `content`, as the `AP` of a widget.
fn new_form(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    content: &[u8],
    font: &FontUse,
    w: &Widget,
) -> Result<Object, Error> {
    let numbers = |a: &[f64]| Object::Array(a.iter().map(|&v| Object::Float(v)).collect());
    let buf = x.mem().bytes_from(content, content.len())?;
    let mut sd = x.new_stream_dict_for_buf(buf);
    sd.dict.insert_name(b"Type", b"XObject");
    sd.dict.insert_name(b"Subtype", b"Form");
    sd.dict.insert_int(b"FormType", 1);
    sd.dict
        .insert(b"BBox", numbers(&[0.0, 0.0, w.width, w.height]));
    sd.dict
        .insert(b"Matrix", numbers(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
    let mut fonts = Dict::default();
    fonts.set(&font.id, Object::Ref(font.ind_ref));
    let mut resources = Dict::default();
    resources.set(b"Font", Object::Dict(fonts));
    sd.dict.insert(b"Resources", Object::Dict(resources));
    sd.encode(x.mem(), cx.cancel)?;
    let n = x.ind_ref_for_new_object(Object::Stream(Box::new(sd)))?;
    let mut ap = Dict::default();
    ap.set(b"N", Object::Ref(n));
    Ok(Object::Dict(ap))
}

/// The stream of the object `r`, if it is one.
fn stream_mut(x: &mut XRefTable, r: Ref) -> Option<&mut StreamDict> {
    match &mut x.entry_mut(r.num)?.object {
        Some(EntryObject::Obj(Object::Stream(sd))) => Some(sd),
        _ => None,
    }
}

/// `updateForm`: replaces the content of the form XObject `n`.
fn update_form(x: &mut XRefTable, cx: &Cx<'_>, n: Ref, content: &[u8]) -> Result<(), Error> {
    let Some(mut sd) = stream_mut(x, n).cloned() else {
        return Err(Error::Panic("updateForm: the object is no stream"));
    };
    sd.content = Some(x.mem().bytes_from(content, content.len())?);
    sd.encode(x.mem(), cx.cancel)?;
    if let Some(stored) = stream_mut(x, n) {
        *stored = sd;
    }
    Ok(())
}

/// Adds `font` to the font resources of the form XObject `n`, whose `Resources` entry is `res`.
/// Go writes into the dictionary that it read them from.
fn add_font_resource(x: &mut XRefTable, n: Ref, res: &Object, font: &FontUse) -> Result<(), Error> {
    let resources = if let Object::Ref(r) = *res {
        x.dereference_dict_mut(r)?
    } else {
        match stream_mut(x, n).and_then(|sd| sd.dict.find_mut(b"Resources")) {
            Some(Object::Dict(d)) => Some(d),
            _ => None,
        }
    };
    if let Some(Object::Dict(fonts)) = resources.and_then(|r| r.find_mut(b"Font")) {
        fonts.set(&font.id, Object::Ref(font.ind_ref));
    }
    Ok(())
}

impl<'a> Input<'a> {
    /// `NewTextField`: a `MaxLen` of the widget replaces the one of the field.
    fn with_max_len(&self, x: &mut XRefTable, d: &Dict) -> Result<Input<'a>, Error> {
        let (max_len, _) = x.dereference_integer_entry(d, b"MaxLen")?;
        Ok(Input {
            max_len: max_len.unwrap_or(self.max_len),
            ..*self
        })
    }
}

/// `renderTextFieldAP`: a new appearance for the widget `d`, with the font of its `DA`.
fn render_text_field_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    input: &Input<'_>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    if let Some(ap) = d.dict_entry(b"AP") {
        let ap = Object::Dict(ap.clone());
        x.delete_object(&ap, cx.cancel)?;
    }
    let input = input.with_max_len(x, d)?;
    let size = rect_size(x, d)?;
    let mut f = fonts.calc(x, cx, d, input.da, has_utf(input.value))?;
    let w = widget(x, d, size)?;
    let content = render_text(x, cx, &w, &mut f, &input)?;
    let ap = new_form(x, cx, &content, &f.font, &w)?;
    d.set(b"AP", ap);
    Ok(())
}

/// `EnsureTextFieldAP`: refreshes the appearance of the widget `d` if it has one with font
/// resources, else makes a new one.
pub(super) fn ensure_text_field_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    input: &Input<'_>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    cx.check()?;
    // `textFieldAppearanceFontResources`.
    let n = d
        .dict_entry(b"AP")
        .and_then(|ap| ap.indirect_ref_entry(b"N"));
    let Some(n) = n else {
        return render_text_field_ap(x, cx, d, input, fonts);
    };
    let (Some(sd), _) = x.dereference_stream_dict(&Object::Ref(n))? else {
        return Err(Error::Panic("nil stream dictionary in the appearance"));
    };
    let Some(res) = sd.dict.find(b"Resources").cloned() else {
        return render_text_field_ap(x, cx, d, input, fonts);
    };
    let fd = x
        .dereference_dict(&res)?
        .and_then(|r| r.dict_entry(b"Font"));
    let Some(fd) = fd.cloned() else {
        return render_text_field_ap(x, cx, d, input, fonts);
    };

    let (mut f, added) = fonts.refresh(x, cx, d, input.da, &fd, input.value)?;
    if added {
        add_font_resource(x, n, &res, &f.font)?;
    }
    let input = input.with_max_len(x, d)?;
    let size = rect_size(x, d)?;
    let w = widget(x, d, size)?;
    let name = &f.font.name;
    let supported = supported_font(name, cx.cancel)
        .map_err(|e| e.context(format!("font {name}: load metrics")))?;
    if !supported {
        return Err(Error::Corrupt(format!("font unavailable: {name}")));
    }
    let content = render_text(x, cx, &w, &mut f, &input)?;
    update_form(x, cx, n, &content)
}

/// What `EnsureDateFieldAP`, `EnsureComboBoxAP` and `EnsureListBoxAP` do: a new appearance for a
/// widget without `AP`, else a new content for its normal one, if that is a reference. `render`
/// makes the content with the font of the `DA`.
pub(super) fn ensure_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    da: Option<&str>,
    need_utf8: bool,
    fonts: &mut Fonts,
    render: impl FnOnce(&mut XRefTable, &Widget, &mut FormFont) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    cx.check()?;
    let n = match d.dict_entry(b"AP") {
        None => None,
        Some(ap) => match ap.indirect_ref_entry(b"N") {
            Some(n) => Some(n),
            None => return Ok(()),
        },
    };
    let size = rect_size(x, d)?;
    let mut f = fonts.calc(x, cx, d, da, need_utf8)?;
    let w = widget(x, d, size)?;
    let content = render(x, &w, &mut f)?;
    match n {
        Some(n) => update_form(x, cx, n, &content),
        None => {
            let ap = new_form(x, cx, &content, &f.font, &w)?;
            d.set(b"AP", ap);
            Ok(())
        }
    }
}

/// `EnsureDateFieldAP`.
pub(super) fn ensure_date_field_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    input: &Input<'_>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    let need_utf8 = has_utf(input.value);
    ensure_ap(x, cx, d, input.da, need_utf8, fonts, |x, w, f| {
        render_date(x, cx, w, f, input.value)
    })
}

/// Ports of the appearance tests of Go's primitives/textField_test.go.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::model::Entry;
    use std::sync::atomic::AtomicBool;

    /// The appearance of a 120 x 20 text field that shows `input` in the core font `name`, the
    /// font object 7 of `x`.
    fn render(x: &mut XRefTable, name: &str, fill_font: bool, input: Input<'_>) -> String {
        let font = FontUse {
            id: b"F".to_vec(),
            name: name.to_string(),
            lang: Vec::new(),
            script: "",
            ind_ref: Ref {
                num: 7,
                generation: 0,
            },
        };
        let w = Widget {
            width: 120.0,
            height: 20.0,
            align: 0,
            background: None,
            border: [0.0; 3],
            border_width: 0.0,
        };
        let cancel = AtomicBool::new(false);
        let cx = Cx::new(x.mem(), &cancel);
        let mut f = FormFont::new(x, font, 10.0, [0.0; 3], fill_font).unwrap();
        let content = render_text(x, &cx, &w, &mut f, &input).unwrap();
        String::from_utf8_lossy(&content).into_owned()
    }

    fn input(value: &str) -> Input<'_> {
        Input {
            value,
            da: None,
            multiline: false,
            comb: false,
            max_len: 0,
        }
    }

    /// `TestTextFieldCombEscapesEachCell`.
    #[test]
    fn comb_escapes_each_cell() {
        let mut x = XRefTable::new(Config::default());
        let comb = Input {
            comb: true,
            max_len: 3,
            ..input("A(B")
        };
        let content = render(&mut x, "Helvetica", false, comb);
        assert!(!content.contains("(\\) Tj"), "{content}");
        assert!(content.contains("(\\() Tj"), "{content}");
        assert_eq!(content.matches(" Tj ").count(), 3, "{content}");
    }

    /// `TestTextFieldAppearanceAppliesFontEncodingDifferences`.
    #[test]
    fn the_encoding_of_a_form_font_applies() {
        let mut differences = Dict::default();
        differences.set(b"BaseEncoding", Object::name("WinAnsiEncoding"));
        let codes = vec![Object::Integer(65), Object::name("B"), Object::name("A")];
        differences.set(b"Differences", Object::Array(codes));
        let mut font = Dict::default();
        font.set(b"Subtype", Object::name("Type1"));
        font.set(b"BaseFont", Object::name("Courier"));
        font.set(b"Encoding", Object::Dict(differences));
        let mut x = XRefTable::new(Config::default());
        x.table.insert(7, Entry::gen0(Object::Dict(font)));

        let content = render(&mut x, "Courier", true, input("AB COMPANY"));
        assert!(content.contains("(BA COMPBNY) Tj"), "{content}");
    }
}
