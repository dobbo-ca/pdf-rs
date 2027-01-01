//! The form field helpers that the export reaches (Go: pkg/pdfcpu/form/form.go: `Fields` :111,
//! `indirectRef` :133, the field names :137-199, `inheritedFieldType` :213, `isField` :241, the
//! `Opt` parsing :292-377, `isRadioButtonGroup` :462, `inheritedV` and `inheritedDV` :618-688,
//! `checkFormTraversal` :1399, `containsFormField` :1406 and `inheritedFieldFlags` and
//! `formFieldFlags` :1978-2014; pkg/pdfcpu/primitives/pdf.go: `FieldFlags`).
//!
//! Go's walks up the `Parent` chain are bounded by the recursion limit and the cycle check of
//! `FormFieldVisit`, except `inheritedV` and `inheritedDV`, which recurse with neither. Here they
//! have both (docs/go-differences.md).

use crate::error::Error;
use crate::ledger::{Held, Mem};
use crate::model::XRefTable;
use crate::model::deref::{text, type_name};
use crate::object::text::string_or_hex_literal;
use crate::object::{Array, Dict, Object, Ref};
use crate::validate::form::{FormFieldVisit, wrap_recursion_error};
use std::borrow::Cow;
use std::sync::atomic::AtomicBool;

/// `primitives.FieldFlags`: the bits of the `Ff` entry of a form field (PDF 32000 tables 221,
/// 226, 228, 230 and 231).
pub mod flags {
    pub const READ_ONLY: i64 = 1 << 0;
    pub const REQUIRED: i64 = 1 << 1;
    pub const NO_EXPORT: i64 = 1 << 2;
    pub const MULTILINE: i64 = 1 << 12;
    pub const PASSWORD: i64 = 1 << 13;
    pub const NO_TOGGLE_TO_OFF: i64 = 1 << 14;
    pub const RADIO: i64 = 1 << 15;
    pub const PUSHBUTTON: i64 = 1 << 16;
    pub const COMBO: i64 = 1 << 17;
    pub const EDIT: i64 = 1 << 18;
    pub const SORT: i64 = 1 << 19;
    pub const FILE_SELECT: i64 = 1 << 20;
    pub const MULTISELECT: i64 = 1 << 21;
    pub const DO_NOT_SPELL_CHECK: i64 = 1 << 22;
    pub const DO_NOT_SCROLL: i64 = 1 << 23;
    pub const COMB: i64 = 1 << 24;
    pub const RICH_TEXT_AND_RADIOS_IN_UNISON: i64 = 1 << 25;
    pub const COMMIT_ON_SEL_CHANGE: i64 = 1 << 26;
}

/// What the walks of one export share: the cancel flag (Go's `context.Context`) and the charge of
/// what the export keeps while it runs (the fields found on the page, the exported fields).
/// Single copies of one object (a field dictionary, an array) are not charged, as in the
/// validators (docs/limits.md, row `t`).
pub(super) struct Cx<'a> {
    pub(super) cancel: &'a AtomicBool,
    held: Held,
}

impl<'a> Cx<'a> {
    pub(super) fn new(mem: &Mem, cancel: &'a AtomicBool) -> Self {
        Self {
            cancel,
            held: mem.hold(),
        }
    }

    /// `contextutil.Check`.
    pub(super) fn check(&self) -> Result<(), Error> {
        crate::write::check(self.cancel)
    }

    /// Books `n` more bytes until the export is done.
    pub(super) fn charge(&mut self, n: u64) -> Result<(), Error> {
        self.held.grow_by(n)
    }
}

/// `fieldInfo`: a field found from one of its widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FieldInfo {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) ft: Option<Vec<u8>>,
    pub(super) ind_ref: Option<Ref>,
}

/// A name or a key as text, as Go's string conversion of it (invalid UTF-8 becomes U+FFFD, where
/// Go keeps the bytes).
pub(super) fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn no_form_fields() -> Error {
    Error::Corrupt("no form fields available".to_string())
}

/// `DereferenceDict` of `r`, as a copy; `None` for null.
fn dict_of(x: &mut XRefTable, r: Ref) -> Result<Option<Dict>, Error> {
    Ok(x.dereference_dict_ref(r)?.cloned())
}

/// `Fields`: the `Fields` array of the form.
///
/// # Errors
/// [`Error::Corrupt`] without a form or without fields, or the errors of the lookup.
pub(super) fn fields(x: &mut XRefTable) -> Result<Array, Error> {
    let Some(form) = x.form.as_ref() else {
        return Err(Error::Corrupt("no form available".to_string()));
    };
    let Some(o) = form.find(b"Fields").cloned() else {
        return Err(no_form_fields());
    };
    let fields = x
        .dereference_array(&o)
        .map_err(|e| e.context("entry Fields: dereference"))?
        .cloned()
        .unwrap_or_default();
    if fields.is_empty() {
        return Err(no_form_fields());
    }
    Ok(fields)
}

/// `indirectRef`: `o` as a reference.
pub(super) fn indirect_ref(o: &Object, context: &str, index: usize) -> Result<Ref, Error> {
    match o {
        Object::Ref(r) => Ok(*r),
        other => Err(Error::Corrupt(format!(
            "{context} entry {index}: expected indirect reference, got {}",
            type_name(other)
        ))),
    }
}

/// `checkFormTraversal`.
fn check_form_traversal(x: &XRefTable, cx: &Cx<'_>, depth: u64) -> Result<(), Error> {
    cx.check()?;
    x.check_recursion_depth("form field tree", depth)
}

/// `containsFormField`: whether `ind_ref` is one of the form's top level `fields`.
fn contains_form_field(cx: &Cx<'_>, fields: &[Object], ind_ref: Ref) -> Result<bool, Error> {
    for o in fields {
        cx.check()?;
        if matches!(o, Object::Ref(r) if *r == ind_ref) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `fullyQualifiedFieldNameDepth`: the object numbers (`id`) and the names (`name`) of `ind_ref`
/// and its ancestors, joined by dots, if the top ancestor is one of `fields`.
pub(super) fn fully_qualified_field_name_depth(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    ind_ref: Ref,
    fields: &[Object],
    id: &mut String,
    name: &mut String,
    depth: u64,
    visit: &mut FormFieldVisit,
) -> Result<bool, Error> {
    check_form_traversal(x, cx, depth)
        .map_err(|e| e.context(format!("field obj#{}", ind_ref.num)))?;
    visit.enter(ind_ref.num)?;
    let r = field_name_node(x, cx, ind_ref, fields, id, name, depth, visit);
    visit.leave(ind_ref.num);
    r
}

/// The body of `fullyQualifiedFieldNameDepth` after `Enter`.
fn field_name_node(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    ind_ref: Ref,
    fields: &[Object],
    id: &mut String,
    name: &mut String,
    depth: u64,
    visit: &mut FormFieldVisit,
) -> Result<bool, Error> {
    let obj_nr = ind_ref.num;
    let d = dict_of(x, ind_ref)
        .map_err(|e| e.context(format!("field obj#{obj_nr}: dereference")))?
        .filter(|d| !d.is_empty())
        .ok_or_else(|| Error::Corrupt("corrupt field".to_string()))?;

    let this_id = obj_nr.to_string();
    let (s, _) = x
        .dereference_string_entry(&d, b"T")
        .map_err(|e| e.context(format!("field obj#{obj_nr}: entry T")))?;
    let this_name = s.unwrap_or_default();

    let Some(parent) = d.indirect_ref_entry(b"Parent") else {
        if !contains_form_field(cx, fields, ind_ref)? {
            return Ok(false);
        }
        *id = this_id;
        *name = this_name;
        return Ok(true);
    };

    // non-terminal field
    let msg = format!("field obj#{obj_nr}: parent obj#{}", parent.num);
    let ok = fully_qualified_field_name_depth(x, cx, parent, fields, id, name, depth + 1, visit)
        .map_err(|e| wrap_recursion_error(msg, e))?;
    if !ok {
        return Ok(false);
    }

    let _grow = x
        .mem()
        .charge((id.len() + name.len() + this_id.len() + this_name.len() + 2) as u64)?;
    id.push('.');
    id.push_str(&this_id);
    if !this_name.is_empty() {
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&this_name);
    }
    Ok(true)
}

/// `fullyQualifiedFieldName`.
pub(super) fn fully_qualified_field_name(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    ind_ref: Ref,
    fields: &[Object],
    id: &mut String,
    name: &mut String,
) -> Result<bool, Error> {
    let mut visit = FormFieldVisit::default();
    fully_qualified_field_name_depth(x, cx, ind_ref, fields, id, name, 0, &mut visit)
}

/// The dictionary of the parent `parent` of a field, which must not be empty.
fn parent_dict(x: &mut XRefTable, parent: Ref) -> Result<Dict, Error> {
    dict_of(x, parent)
        .map_err(|e| e.context(format!("parent obj#{}: dereference", parent.num)))?
        .filter(|p| !p.is_empty())
        .ok_or_else(|| Error::Corrupt(format!("parent obj#{}: missing field", parent.num)))
}

/// `inheritedFieldType`: the `FT` of `d` or of its nearest ancestor that has one.
pub(super) fn inherited_field_type(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
) -> Result<Option<Vec<u8>>, Error> {
    let mut visit = FormFieldVisit::default();
    let mut cur = Cow::Borrowed(d);
    let mut depth = 0u64;
    loop {
        check_form_traversal(x, cx, depth)?;
        let (ft, _) = x.dereference_name_entry(&cur, b"FT")?;
        if ft.is_some() {
            return Ok(ft);
        }
        let Some(parent) = cur.indirect_ref_entry(b"Parent") else {
            return Ok(None);
        };
        visit.enter(parent.num)?;
        cur = Cow::Owned(parent_dict(x, parent)?);
        depth = depth.saturating_add(1);
    }
}

/// `inheritedFieldFlags`: the `Ff` of `d` or of its nearest ancestor that has one. Unlike
/// [`inherited_field_type`], an ancestor that is null (not one that is empty) is an error, and
/// there is no cancel check.
pub(super) fn inherited_field_flags(x: &mut XRefTable, d: &Dict) -> Result<Option<i64>, Error> {
    let mut visit = FormFieldVisit::default();
    let mut cur = Cow::Borrowed(d);
    let mut depth = 0u64;
    loop {
        x.check_recursion_depth("form field flags", depth)?;
        let (ff, _) = x.dereference_integer_entry(&cur, b"Ff")?;
        if ff.is_some() {
            return Ok(ff);
        }
        let Some(parent) = cur.indirect_ref_entry(b"Parent") else {
            return Ok(None);
        };
        visit.enter(parent.num)?;
        let p = dict_of(x, parent)
            .map_err(|e| e.context(format!("parent obj#{}: dereference", parent.num)))?
            .ok_or_else(|| Error::Corrupt(format!("parent obj#{}: missing field", parent.num)))?;
        cur = Cow::Owned(p);
        depth = depth.saturating_add(1);
    }
}

/// `formFieldFlags`: the inherited flags and whether the field is read only.
pub(super) fn form_field_flags(x: &mut XRefTable, d: &Dict) -> Result<(Option<i64>, bool), Error> {
    let ff = inherited_field_flags(x, d)?;
    let locked = ff.is_some_and(|f| f & flags::READ_ONLY != 0);
    Ok((ff, locked))
}

/// `isRadioButtonGroup`.
pub(super) fn is_radio_button_group(ff: Option<i64>) -> bool {
    ff.is_some_and(|f| f & flags::RADIO != 0)
}

/// `isField`: the field that the widget or field `ind_ref` is, or is part of (a separate widget
/// belongs to its terminal parent, PDF 2.0 12.7.4.2), if it descends from one of `fields`.
pub(super) fn is_field(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    ind_ref: Ref,
    fields: &[Object],
) -> Result<Option<FieldInfo>, Error> {
    let obj_nr = ind_ref.num;
    let Some(mut d) = dict_of(x, ind_ref)
        .map_err(|e| e.context(format!("widget obj#{obj_nr}: dereference")))?
        .filter(|d| !d.is_empty())
    else {
        return Ok(None);
    };

    let mut field_ref = ind_ref;
    let named = d.find(b"T").is_some();
    if let Some(parent) = d.indirect_ref_entry(b"Parent")
        && !named
    {
        let msg = format!(
            "widget obj#{obj_nr}: parent obj#{}: dereference",
            parent.num
        );
        let Some(p) = dict_of(x, parent)
            .map_err(|e| e.context(msg))?
            .filter(|p| !p.is_empty())
        else {
            return Ok(None);
        };
        d = p;
        field_ref = parent;
    }

    let (mut id, mut name) = (String::new(), String::new());
    if !fully_qualified_field_name(x, cx, field_ref, fields, &mut id, &mut name)? {
        return Ok(None);
    }

    let ft = inherited_field_type(x, cx, &d)
        .map_err(|e| e.context(format!("field obj#{}: entry FT", field_ref.num)))?;
    Ok(Some(FieldInfo {
        id,
        name,
        ft,
        ind_ref: (field_ref != ind_ref).then_some(field_ref),
    }))
}

/// `extractStrings`: the texts of the string or `[export value, text]` pair elements of `a`,
/// trimmed; blank ones only if `keep_blank`.
fn extract_strings(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    a: &[Object],
    keep_blank: bool,
) -> Result<Vec<String>, Error> {
    let mut ss = Vec::new();
    // Many elements can refer to one long string, whose decoding is the work of each.
    let mut held = x.mem().hold();
    for (i, o) in a.iter().enumerate() {
        cx.check()?;
        let o = x
            .dereference(o)
            .map_err(|e| e.context(format!("array[{i}]: dereference")))?
            .clone();
        let corrupt = || Error::Corrupt(format!("array[{i}]: corrupt choice field"));
        let s = match &o {
            Object::String(_) | Object::Hex(_) => {
                text(&o).map_err(|e| e.context(format!("array[{i}]: decode string")))?
            }
            Object::Array(p) => match p.as_slice() {
                [_, label] => x
                    .dereference_text(label)
                    .map_err(|e| e.context(format!("array[{i}][1]: decode string")))?,
                _ => return Err(corrupt()),
            },
            _ => return Err(corrupt()),
        };
        let s = s.trim();
        if !s.is_empty() || keep_blank {
            held.grow_by((size_of::<String>() + s.len()) as u64)?;
            ss.push(s.to_string());
        }
    }
    Ok(ss)
}

/// `parseOptions` (not required): the texts of the `Opt` array, blanks dropped.
pub(super) fn parse_options(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
) -> Result<Vec<String>, Error> {
    parse_opt(x, cx, d, false)
}

/// `parseChoiceOptions`: as [`parse_options`] with the blank ones, so that a selection index is
/// the position in `Opt`.
pub(super) fn parse_choice_options(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
) -> Result<Vec<String>, Error> {
    parse_opt(x, cx, d, true)
}

fn parse_opt(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
    keep_blank: bool,
) -> Result<Vec<String>, Error> {
    let Some(o) = d.find(b"Opt") else {
        return Ok(Vec::new());
    };
    let a = x
        .dereference_array(o)
        .map_err(|e| e.context("entry Opt: dereference"))?
        .cloned()
        .unwrap_or_default();
    extract_strings(x, cx, &a, keep_blank).map_err(|e| e.context("entry Opt"))
}

/// `parseStringLiteralArray`: the entry `key` as a string (one text) or an array of them.
pub(super) fn parse_string_literal_array(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
    key: &[u8],
) -> Result<Vec<String>, Error> {
    let Some(o) = d.find(key).filter(|o| !o.is_null()) else {
        return Ok(Vec::new());
    };
    let k = lossy(key);
    let o = x
        .dereference(o)
        .map_err(|e| e.context(format!("entry {k}: dereference")))?
        .clone();
    match &o {
        Object::String(_) | Object::Hex(_) => {
            let s = text(&o).map_err(|e| e.context(format!("entry {k}: decode string")))?;
            Ok(vec![s])
        }
        Object::Array(a) => {
            extract_strings(x, cx, a, false).map_err(|e| e.context(format!("entry {k}")))
        }
        _ => Ok(Vec::new()),
    }
}

/// `inheritedV` and `inheritedDV`: the text of the entry `key` of `d` or of its nearest ancestor
/// that has it, empty if none does. Go recurses with no depth or cycle check here; this walk has
/// both ([`FormFieldVisit`] and the recursion limit), as the other walks up the tree do.
fn inherited_string(x: &mut XRefTable, cx: &Cx<'_>, d: &Dict, key: &[u8]) -> Result<String, Error> {
    let k = lossy(key);
    let mut visit = FormFieldVisit::default();
    let mut cur = Cow::Borrowed(d);
    let mut depth = 0u64;
    loop {
        cx.check()?;
        x.check_recursion_depth("form field value", depth)?;
        if let Some(o) = cur.find(key).cloned() {
            let o = x
                .dereference(&o)
                .map_err(|e| e.context(format!("entry {k}: dereference")))?
                .clone();
            return string_or_hex_literal(&o)
                .map_err(|e| e.context(format!("entry {k}: decode string")));
        }
        let Some(parent) = cur.indirect_ref_entry(b"Parent") else {
            return Ok(String::new());
        };
        visit.enter(parent.num)?;
        let msg = format!("entry Parent obj#{}: dereference", parent.num);
        let Some(p) = dict_of(x, parent).map_err(|e| e.context(msg))? else {
            return Ok(String::new());
        };
        cur = Cow::Owned(p);
        depth = depth.saturating_add(1);
    }
}

/// `getV`.
pub(super) fn get_v(x: &mut XRefTable, cx: &Cx<'_>, d: &Dict) -> Result<String, Error> {
    inherited_string(x, cx, d, b"V")
}

/// `getDV`.
pub(super) fn get_dv(x: &mut XRefTable, cx: &Cx<'_>, d: &Dict) -> Result<String, Error> {
    inherited_string(x, cx, d, b"DV")
}
