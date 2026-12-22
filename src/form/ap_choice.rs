//! The appearance streams of combo boxes and list boxes (Go: primitives/comboBox.go
//! `NewComboBox`, `renderN` and `EnsureComboBoxAP`, primitives/listBox.go the same for a list
//! box).

use super::ap_text::{Widget, check_size, ensure_ap, f2, put, rgb, set_font, show};
use super::da::{Fonts, FormFont};
use super::field::Cx;
use super::layout::{aligned_field_text_x, decode_utf8_to_byte, font_line_metrics};
use crate::error::Error;
use crate::font::repository::{is_core_font, text_bounding_box};
use crate::model::XRefTable;
use crate::object::Dict;

/// The background of a selected option.
const SELECTED: [f32; 3] = [0.600_006, 0.756_866, 0.854_904];

/// The clipping path of the text.
fn clip(w: &Widget, buf: &mut Vec<u8>) {
    let (width, height) = (f2(w.width - 2.0), f2(w.height - 2.0));
    put(buf, &format!("1 1 {width} {height} re W n "));
}

/// The string literal body that shows `s` and its offset from the left.
fn line(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &FormFont,
    s: &str,
) -> Result<(Vec<u8>, f64), Error> {
    let bytes = if is_core_font(&f.font.name) {
        decode_utf8_to_byte(s)
    } else {
        s.as_bytes().to_vec()
    };
    let bb = text_bounding_box(&bytes, &f.font.name, f.size, cx.cancel)?;
    let s = f.prepare_bytes(x, cx, &bytes, true, f.rtl())?;
    let at = aligned_field_text_x(w.align, w.width, bb.width(), w.border_width);
    Ok((s, at))
}

/// `ComboBox.renderN`.
fn render_combo(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &FormFont,
    value: &str,
) -> Result<Vec<u8>, Error> {
    let context = |e: Error| e.context("combo box text");
    let mut buf = Vec::new();
    w.background(&mut buf, true);
    put(&mut buf, "/Tx BMC q ");
    clip(w, &mut buf);
    let (s, at) = line(x, cx, w, f, value).map_err(context)?;
    let (lh, descent) = font_line_metrics(&f.font.name, f.size, cx.cancel).map_err(context)?;
    put(&mut buf, "BT ");
    set_font(&mut buf, f);
    show(&mut buf, at, (w.height - lh) / 2.0 + descent, &s);
    put(&mut buf, "ET Q EMC ");
    w.border(&mut buf);
    check_size(&buf)?;
    Ok(buf)
}

/// `ListBox.renderN`: the options `opts` from the top, those at `ind` highlighted.
fn render_list(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    w: &Widget,
    f: &FormFont,
    opts: &[String],
    ind: &[usize],
) -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    w.background(&mut buf, true);
    put(&mut buf, "/Tx BMC q ");
    clip(w, &mut buf);
    let (lh, descent) = font_line_metrics(&f.font.name, f.size, cx.cancel)
        .map_err(|e| e.context("list box text"))?;
    for &i in ind {
        cx.check()?;
        let y = w.height - w.border_width - (i + 1) as f64 * lh;
        let (col, y, width, height) = (rgb(SELECTED), f2(y), f2(w.width - 2.0), f2(lh));
        put(&mut buf, &format!("{col} rg 1 {y} {width} {height} re f "));
        check_size(&buf)?;
    }
    let top = w.height + descent - w.border_width;
    for (i, opt) in opts.iter().enumerate() {
        cx.check()?;
        let (s, at) = line(x, cx, w, f, opt)
            .map_err(|e| e.context(format!("list box option {}", i + 1)))?;
        put(&mut buf, "BT ");
        if i == 0 {
            set_font(&mut buf, f);
        }
        show(&mut buf, at, top - (i + 1) as f64 * lh, &s);
        put(&mut buf, "ET ");
        check_size(&buf)?;
    }
    put(&mut buf, "Q EMC q ");
    w.stroke(&mut buf, w.border_width);
    put(&mut buf, "Q ");
    check_size(&buf)?;
    Ok(buf)
}

/// `EnsureComboBoxAP`: the appearance of the widget `d` shows `value`.
pub(super) fn ensure_combo_box_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    value: &str,
    da: Option<&str>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    ensure_ap(x, cx, d, da, false, fonts, |x, w, f| {
        render_combo(x, cx, w, f, value)
    })
}

/// `EnsureListBoxAP`: the appearance of the widget `d` shows `opts` with those at `ind`
/// selected.
pub(super) fn ensure_list_box_ap(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    opts: &[String],
    ind: &[usize],
    da: Option<&str>,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    ensure_ap(x, cx, d, da, false, fonts, |x, w, f| {
        render_list(x, cx, w, f, opts, ind)
    })
}
