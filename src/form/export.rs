//! `ExportForm` and the extraction of each field kind (Go: pkg/pdfcpu/form/export.go:228-889).
//!
//! Go keeps the fields it has exported in slices of pointers and appends the page of a later
//! widget to the field it already has; here the fields are values in the vectors of [`Form`] and
//! the page is pushed through `iter_mut`.
//!
//! Differences from Go that can show in the output:
//!
//! * The radio options that come from the appearance states of the widgets (no `Opt`) are taken
//!   from a `BTreeMap`, so a widget with several states other than `Off` gives them in byte order.
//!   Go gives them in map order, which is random.
//! * The names that the options, defaults and values of a radio button group are read from are
//!   converted lossily: bytes that are not UTF-8 become U+FFFD.

use super::date;
use super::field::{
    Cx, FieldInfo, flags, form_field_flags, get_dv, get_v, indirect_ref, inherited_field_flags,
    is_field, is_radio_button_group, lossy, parse_options, parse_string_literal_array,
};
use super::{
    CheckBox, ComboBox, DateField, Form, FormGroup, Header, ListBox, RadioButtonGroup, TextField,
};
use crate::env::WriteEnv;
use crate::error::Error;
use crate::model::XRefTable;
use crate::model::deref::type_name;
use crate::object::text::string_or_hex_literal;
use crate::object::{Dict, Object};
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

/// The state name of an unchecked button.
const OFF: &[u8] = b"Off";

/// The ledger charge of one more page in a field.
const PAGE_BYTES: u64 = 8;

/// The text of `ss`, for a ledger charge.
fn text_bytes(ss: &[&str]) -> u64 {
    ss.iter().map(|s| s.len() as u64).sum()
}

/// The strings of `ss` and their headers, for a ledger charge.
fn list_bytes(ss: &[String]) -> u64 {
    ss.iter()
        .map(|s| (s.len() + size_of::<String>()) as u64)
        .sum()
}

/// `locateAPN`: the appearance states (the dictionary `N` of `AP`) of the widget `d`, `None` for
/// a single appearance stream, which has no named states.
pub(super) fn locate_apn(x: &mut XRefTable, d: &Dict) -> Result<Option<Dict>, Error> {
    let missing_ap = || Error::Corrupt("corrupt form field: missing entry \"AP\"".to_string());
    let missing_n = || Error::Corrupt("corrupt AP field: missing entry \"N\"".to_string());

    let obj = d.find(b"AP").cloned().ok_or_else(missing_ap)?;
    let d1 = x
        .dereference_dict(&obj)
        .map_err(|e| e.context("entry AP: dereference"))?
        .filter(|d1| !d1.is_empty())
        .ok_or_else(missing_ap)?
        .clone();

    let obj = d1.find(b"N").cloned().ok_or_else(missing_n)?;
    match x
        .dereference(&obj)
        .map_err(|e| e.context("entry AP/N: dereference"))?
    {
        Object::Null => Err(missing_n()),
        Object::Dict(n) if n.is_empty() => Err(missing_n()),
        Object::Dict(n) => Ok(Some(n.clone())),
        // A single appearance stream does not provide named appearance states.
        Object::Stream(_) => Ok(None),
        other => Err(Error::Corrupt(format!(
            "corrupt AP field: entry \"N\" has unsupported type {}",
            type_name(other)
        ))),
    }
}

/// `extractRadioButtonGroupOptions`: the options (the texts of `Opt`, and `true`) or, without
/// `Opt`, the appearance states other than `Off` of the widgets on the first page that has one.
pub(super) fn extract_radio_button_group_options(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
) -> Result<(Vec<String>, bool), Error> {
    let mut opts = parse_options(x, cx, d)?;
    if !opts.is_empty() {
        return Ok((opts, true));
    }

    let no_kids = Vec::new();
    let kids = d.array_entry(b"Kids").unwrap_or(&no_kids);
    // Go scans `opts` for each state; the set keeps the order and bounds the work.
    let mut seen = BTreeSet::new();
    let mut p = 0;
    for (i, o) in kids.iter().enumerate() {
        cx.check()?;
        let kid = x
            .dereference_dict(o)
            .map_err(|e| e.context(format!("entry Kids[{i}]: dereference")))?
            .cloned()
            .unwrap_or_default();

        if let Some(page) = kid.indirect_ref_entry(b"P") {
            if p == 0 {
                p = page.num;
            } else if p != page.num {
                continue;
            }
        }

        let states =
            locate_apn(x, &kid).map_err(|e| e.context(format!("entry Kids[{i}]: appearance")))?;
        for (k, _) in states.iter().flat_map(Dict::iter) {
            let k = lossy(k);
            if k.as_bytes() != OFF && seen.insert(k.clone()) {
                opts.push(k);
            }
        }
    }

    Ok((opts, false))
}

/// `resolveOption`: `s`, or with explicit options the option that the index `s` names.
fn resolve_option(s: &str, opts: &[String], explicit: bool) -> Result<String, Error> {
    if opts.is_empty() || !explicit {
        return Ok(s.to_string());
    }
    let j = s
        .parse::<i64>()
        .map_err(|e| Error::Corrupt(format!("option index {s:?}: {e}")))?;
    usize::try_from(j)
        .ok()
        .and_then(|j| opts.get(j))
        .cloned()
        .ok_or_else(|| Error::Corrupt(format!("option index {j} out of range [0,{})", opts.len())))
}

/// `extractRadioButtonGroup`.
pub(super) fn extract_radio_button_group(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
) -> Result<RadioButtonGroup, Error> {
    let (options, explicit) = extract_radio_button_group_options(x, cx, d)?;
    let mut rbg = RadioButtonGroup {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        options,
        locked,
        ..RadioButtonGroup::default()
    };

    let msg = format!("radio button group {id}");
    let (dv, _) = x
        .dereference_name_entry(d, b"DV")
        .map_err(|e| e.context(msg.as_str()))?;
    if let Some(dv) = dv {
        rbg.default = resolve_option(&lossy(&dv), &rbg.options, explicit)?;
    }

    let (v, _) = x
        .dereference_name_entry(d, b"V")
        .map_err(|e| e.context(msg.as_str()))?;
    if let Some(v) = v {
        let n = resolve_option(&lossy(&v), &rbg.options, explicit)?;
        if n.as_bytes() != OFF {
            rbg.value = n;
        }
    }

    Ok(rbg)
}

/// `extractCheckBox`.
pub(super) fn extract_check_box(
    x: &mut XRefTable,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
) -> Result<CheckBox, Error> {
    let mut cb = CheckBox {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        locked,
        ..CheckBox::default()
    };

    let msg = format!("checkbox {id}");
    let (dv, _) = x
        .dereference_name_entry(d, b"DV")
        .map_err(|e| e.context(msg.as_str()))?;
    if let Some(n) = dv {
        cb.default = n.as_slice() != OFF;
    }

    let (v, _) = x
        .dereference_name_entry(d, b"V")
        .map_err(|e| e.context(msg.as_str()))?;
    if let Some(n) = v {
        cb.value = !n.is_empty() && n.as_slice() != OFF;
    }

    Ok(cb)
}

/// The trimmed text of the string entry `key` of `d`, for `DV` and `V` of a choice field.
fn trimmed_entry(x: &mut XRefTable, d: &Dict, key: &[u8]) -> Result<Option<String>, Error> {
    let (s, _) = x
        .dereference_string_entry(d, key)
        .map_err(|e| e.context(format!("entry {}", lossy(key))))?;
    Ok(s.map(|s| s.trim().to_string()))
}

/// `extractComboBox`.
pub(super) fn extract_combo_box(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
) -> Result<ComboBox, Error> {
    let mut cb = ComboBox {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        locked,
        ..ComboBox::default()
    };
    cb.default = trimmed_entry(x, d, b"DV")?.unwrap_or_default();
    cb.value = trimmed_entry(x, d, b"V")?.unwrap_or_default();
    cb.options = parse_options(x, cx, d)?;
    Ok(cb)
}

/// `dateFormatFromJSAction`: the date format that `AFDate_FormatEx("<format>")` in the format
/// action (`AA`, `F`, `JS`) of the field names.
fn date_format_from_js_action(x: &mut XRefTable, d: &Dict) -> Result<Option<&'static str>, Error> {
    const CALL: &str = "AFDate_FormatEx(\"";
    let Some(d1) = d.dict_entry(b"AA").filter(|d1| !d1.is_empty()) else {
        return Ok(None);
    };
    let Some(d2) = d1.dict_entry(b"F").filter(|d2| !d2.is_empty()) else {
        return Ok(None);
    };
    let (s, _) = x
        .dereference_string_entry(d2, b"JS")
        .map_err(|e| e.context("date format action entry JS"))?;
    let Some(mut value) = s else {
        return Ok(None);
    };
    if let Some(i) = value.find(CALL) {
        let rest = value.get(i + CALL.len()..).unwrap_or_default();
        let Some(to) = rest.find('"') else {
            return Err(Error::Corrupt(
                "date format action: missing closing quote".to_string(),
            ));
        };
        value = rest.get(..to).unwrap_or_default().to_string();
    }
    Ok(date::for_fmt_ext(&value))
}

/// `dateStringEntry`: the text of the entry `key` of `d`, `None` if there is none.
fn date_string_entry(x: &mut XRefTable, d: &Dict, key: &[u8]) -> Result<Option<String>, Error> {
    let Some(o) = d.find(key).cloned() else {
        return Ok(None);
    };
    let k = lossy(key);
    let o = x
        .dereference(&o)
        .map_err(|e| e.context(format!("entry {k}: dereference")))?
        .clone();
    string_or_hex_literal(&o)
        .map(Some)
        .map_err(|e| e.context(format!("entry {k}: decode string")))
}

/// `extractDateFormat`: the date format of a text field, from its format action, else from the
/// default value, else from the value.
pub(super) fn extract_date_format(
    x: &mut XRefTable,
    d: &Dict,
) -> Result<Option<&'static str>, Error> {
    if let Some(df) = date_format_from_js_action(x, d)? {
        return Ok(Some(df));
    }
    for key in [&b"DV"[..], &b"V"[..]] {
        if let Some(s) = date_string_entry(x, d, key)?
            && let Some(df) = date::for_date(&s)
        {
            return Ok(Some(df));
        }
    }
    Ok(None)
}

/// `extractDateField`.
fn extract_date_field(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    format: &str,
    locked: bool,
) -> Result<DateField, Error> {
    Ok(DateField {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        format: format.to_string(),
        value: get_v(x, cx, d)?,
        default: get_dv(x, cx, d)?,
        locked,
    })
}

/// `extractTextField`.
fn extract_text_field(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    ff: Option<i64>,
    locked: bool,
) -> Result<TextField, Error> {
    let multiline = ff.is_some_and(|f| f & flags::MULTILINE != 0);
    let (max_len, _) = x.dereference_integer_entry(d, b"MaxLen")?;
    let mut tf = TextField {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        max_len: max_len.unwrap_or_default(),
        multiline,
        locked,
        ..TextField::default()
    };
    tf.value = get_v(x, cx, d)?;
    tf.default = get_dv(x, cx, d)?;
    Ok(tf)
}

/// `extractListBox`.
fn extract_list_box(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    page: i64,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
    multi: bool,
) -> Result<ListBox, Error> {
    let mut lb = ListBox {
        pages: vec![page],
        id: id.to_string(),
        name: name.to_string(),
        alt_name: alt_name.to_string(),
        multi,
        locked,
        ..ListBox::default()
    };

    if multi {
        lb.defaults = parse_string_literal_array(x, cx, d, b"DV")?;
        lb.values = parse_string_literal_array(x, cx, d, b"V")?;
    } else {
        lb.defaults = trimmed_entry(x, d, b"DV")?.into_iter().collect();
        lb.values = trimmed_entry(x, d, b"V")?.into_iter().collect();
    }
    lb.options = parse_options(x, cx, d)?;
    Ok(lb)
}

/// `filepath.Base` (Unix).
fn base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let p = path.trim_end_matches('/');
    if p.is_empty() {
        return "/".to_string();
    }
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// `header`: the meta data of the document. The version is this crate's, the creation time the
/// clock of `env`.
fn header(x: &XRefTable, source: &str, env: &WriteEnv) -> Header {
    Header {
        source: base(source),
        version: format!("pdf-rs {}", env!("CARGO_PKG_VERSION")),
        creation: env.now.zone_string(),
        id: Vec::new(),
        title: x.title.clone(),
        author: x.author.clone(),
        creator: x.creator.clone(),
        producer: x.producer.clone(),
        subject: x.subject.clone(),
        keywords: x.keywords.clone(),
    }
}

/// `fieldsForAnnots`: the fields that the widgets of the page `annots` are or belong to, in the
/// order of the widgets, each field once.
pub(super) fn fields_for_annots(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    annots: &[Object],
    fields: &[Object],
) -> Result<Vec<FieldInfo>, Error> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();

    for (i, v) in annots.iter().enumerate() {
        cx.check()?;
        if matches!(v, Object::Dict(_)) {
            // Relaxed validation may retain direct annotations, but form widgets are referenced
            // indirectly.
            continue;
        }
        let ind_ref = indirect_ref(v, "page Annots", i)?;

        let Some(mut fi) = is_field(x, cx, ind_ref, fields)? else {
            continue;
        };
        if fi.ind_ref.is_none() {
            fi.ind_ref = Some(ind_ref);
        }

        if seen.insert(fi.id.clone()) {
            let ft = fi.ft.as_ref().map_or(0, Vec::len);
            let bytes = 2 * fi.id.len() + fi.name.len() + ft + size_of::<FieldInfo>();
            cx.charge(bytes as u64)?;
            result.push(fi);
        }
    }

    Ok(result)
}

/// `exportBtn`: a checkbox or a radio button group. A pushbutton has no value and is skipped.
pub(super) fn export_btn(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    page: i64,
    form: &mut Form,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
    ok: &mut bool,
    ff: Option<i64>,
) -> Result<(), Error> {
    if ff.is_some_and(|f| f & flags::PUSHBUTTON != 0) {
        return Ok(());
    }

    if is_radio_button_group(ff) {
        if let Some(rb) = form
            .radio_button_groups
            .iter_mut()
            .find(|rb| rb.id == id && rb.name == name)
        {
            cx.charge(PAGE_BYTES)?;
            rb.pages.push(page);
            return Ok(());
        }

        let rbg = extract_radio_button_group(x, cx, page, d, id, name, alt_name, locked)?;
        let strs = text_bytes(&[&rbg.id, &rbg.name, &rbg.alt_name, &rbg.default, &rbg.value]);
        cx.charge(size_of::<RadioButtonGroup>() as u64 + strs + list_bytes(&rbg.options))?;
        form.radio_button_groups.push(rbg);
        *ok = true;
        return Ok(());
    }

    if let Some(cb) = form
        .check_boxes
        .iter_mut()
        .find(|cb| cb.name == name && cb.id == id)
    {
        cx.charge(PAGE_BYTES)?;
        cb.pages.push(page);
        return Ok(());
    }

    let cb = extract_check_box(x, page, d, id, name, alt_name, locked)?;
    cx.charge(size_of::<CheckBox>() as u64 + text_bytes(&[&cb.id, &cb.name, &cb.alt_name]))?;
    form.check_boxes.push(cb);
    *ok = true;
    Ok(())
}

/// `exportCh`: a combo box or a list box.
pub(super) fn export_ch(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    page: i64,
    form: &mut Form,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
    ok: &mut bool,
) -> Result<(), Error> {
    let ff = inherited_field_flags(x, d)?;

    if ff.is_some_and(|f| f & flags::COMBO != 0) {
        if let Some(cb) = form
            .combo_boxes
            .iter_mut()
            .find(|cb| cb.name == name && cb.id == id)
        {
            cx.charge(PAGE_BYTES)?;
            cb.pages.push(page);
            return Ok(());
        }

        let cb = extract_combo_box(x, cx, page, d, id, name, alt_name, locked)?;
        let strs = text_bytes(&[&cb.id, &cb.name, &cb.alt_name, &cb.default, &cb.value]);
        cx.charge(size_of::<ComboBox>() as u64 + strs + list_bytes(&cb.options))?;
        form.combo_boxes.push(cb);
        *ok = true;
        return Ok(());
    }

    if let Some(lb) = form
        .list_boxes
        .iter_mut()
        .find(|lb| lb.name == name && lb.id == id)
    {
        cx.charge(PAGE_BYTES)?;
        lb.pages.push(page);
        return Ok(());
    }

    let multi = ff.is_some_and(|f| f & flags::MULTISELECT != 0);
    let lb = extract_list_box(x, cx, page, d, id, name, alt_name, locked, multi)?;
    let strs = text_bytes(&[&lb.id, &lb.name, &lb.alt_name]);
    let lists = list_bytes(&lb.options) + list_bytes(&lb.defaults) + list_bytes(&lb.values);
    cx.charge(size_of::<ListBox>() as u64 + strs + lists)?;
    form.list_boxes.push(lb);
    *ok = true;
    Ok(())
}

/// `exportTx`: a date field if the field has a date format, else a text field.
pub(super) fn export_tx(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    page: i64,
    form: &mut Form,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    ff: Option<i64>,
    locked: bool,
    ok: &mut bool,
) -> Result<(), Error> {
    if let Some(format) = extract_date_format(x, d)? {
        if let Some(df) = form
            .date_fields
            .iter_mut()
            .find(|df| df.name == name && df.id == id)
        {
            cx.charge(PAGE_BYTES)?;
            df.pages.push(page);
            return Ok(());
        }

        let df = extract_date_field(x, cx, page, d, id, name, alt_name, format, locked)?;
        let strs = text_bytes(&[&df.id, &df.name, &df.alt_name, &df.default, &df.value]);
        cx.charge(size_of::<DateField>() as u64 + strs + df.format.len() as u64)?;
        form.date_fields.push(df);
        *ok = true;
        return Ok(());
    }

    if let Some(tf) = form
        .text_fields
        .iter_mut()
        .find(|tf| tf.name == name && tf.id == id)
    {
        cx.charge(PAGE_BYTES)?;
        tf.pages.push(page);
        return Ok(());
    }

    let tf = extract_text_field(x, cx, page, d, id, name, alt_name, ff, locked)?;
    let strs = text_bytes(&[&tf.id, &tf.name, &tf.alt_name, &tf.default, &tf.value]);
    cx.charge(size_of::<TextField>() as u64 + strs)?;
    form.text_fields.push(tf);
    *ok = true;
    Ok(())
}

/// `exportPageField`: the field `d` of type `ft`. Other types (`Sig`) are not exported.
pub(super) fn export_page_field(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    ft: &[u8],
    page: i64,
    form: &mut Form,
    d: &Dict,
    id: &str,
    name: &str,
    alt_name: &str,
    locked: bool,
    ok: &mut bool,
    ff: Option<i64>,
) -> Result<(), Error> {
    match ft {
        b"Btn" => export_btn(x, cx, page, form, d, id, name, alt_name, locked, ok, ff),
        b"Ch" => export_ch(x, cx, page, form, d, id, name, alt_name, locked, ok),
        b"Tx" => export_tx(x, cx, page, form, d, id, name, alt_name, ff, locked, ok),
        _ => Ok(()),
    }
}

/// `exportPageFields`: the fields of one page.
fn export_page_fields(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    page: i64,
    form: &mut Form,
    fields: &[FieldInfo],
    ok: &mut bool,
) -> Result<(), Error> {
    for fi in fields {
        cx.check()?;
        let (id, name) = (fi.id.as_str(), fi.name.as_str());

        // `fieldsForAnnots` has set it.
        let ind_ref = fi
            .ind_ref
            .ok_or(Error::Panic("form field without a reference"))?;
        let Some(d) = x
            .dereference_dict_ref(ind_ref)
            .map_err(|e| e.context(format!("field {id} obj#{}: dereference", ind_ref.num)))?
            .cloned()
            .filter(|d| !d.is_empty())
        else {
            continue;
        };

        let (ff, locked) = form_field_flags(x, &d).map_err(|e| e.context(format!("field {id}")))?;

        let ft = match &fi.ft {
            Some(ft) => ft.clone(),
            None => x
                .dereference_name_entry(&d, b"FT")
                .map_err(|e| e.context(format!("field {id}: entry FT")))?
                .0
                .ok_or_else(|| {
                    Error::Corrupt("corrupt form field: missing entry FT".to_string())
                })?,
        };

        let alt_name = match x.dereference_string_entry(&d, b"TU") {
            Err(e) => return Err(e.context(format!("field {id}: entry TU"))),
            Ok((None, true)) => {
                return Err(
                    Error::Corrupt("expected StringLiteral or HexLiteral".to_string())
                        .context(format!("field {id}: entry TU")),
                );
            }
            Ok((s, _)) => s.unwrap_or_default(),
        };

        export_page_field(
            x, cx, &ft, page, form, &d, id, name, &alt_name, locked, ok, ff,
        )
        .map_err(|e| e.context(format!("field {id}")))?;
    }

    Ok(())
}

/// `ExportForm`: the fields of the form of `x`, as a [`FormGroup`] of one [`Form`], and whether it
/// has any. Fields are taken page by page, in the order of the page's widgets, and a field on
/// several pages has them all in `pages`. Pushbuttons and signature fields are left out.
/// `source` is the file name that the header keeps (its base name), `env` the clock of the
/// header's creation time.
///
/// The document has to be read and validated (and, for the form fonts, optimized): `x.form` and
/// the page count are set by validation.
///
/// # Errors
/// [`Error::Cancelled`] (checked per page, per widget and per field), the errors of the
/// lookups with the page, the field and the entry as context, the cycle and recursion errors of
/// the field tree, [`Error::Alloc`].
pub fn export_form(
    x: &mut XRefTable,
    source: &str,
    env: &WriteEnv,
    cancel: &AtomicBool,
) -> Result<(FormGroup, bool), Error> {
    let mut cx = Cx::new(x.mem(), cancel);
    cx.check()?;
    let fields = super::field::fields(x).map_err(|e| e.context("AcroForm Fields"))?;

    let header = header(x, source, env);
    let mut form = Form::default();
    let mut ok = false;

    for i in 1..=x.page_count {
        cx.check()?;

        let (d, _, _) = x
            .page_dict(i, cancel)
            .map_err(|e| e.context(format!("page {i}: page dictionary")))?;

        let Some(o) = d.find(b"Annots") else {
            continue;
        };
        let annots = x
            .dereference_array(o)
            .map_err(|e| e.context(format!("page {i}: Annots")))?
            .cloned()
            .unwrap_or_default();

        let page_fields = fields_for_annots(x, &mut cx, &annots, &fields)
            .map_err(|e| e.context(format!("page {i}: resolve fields")))?;

        export_page_fields(x, &mut cx, i, &mut form, &page_fields, &mut ok)
            .map_err(|e| e.context(format!("page {i}: export fields")))?;
    }

    cx.check()?;
    let group = FormGroup {
        header,
        forms: vec![form],
    };
    Ok((group, ok))
}
