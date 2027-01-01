//! `FillForm` (Go: pkg/pdfcpu/form/fill.go: `FillDetails` (the JSON branch) :463-515,
//! `matchingRadioButtonState` to `fillCh` :517-996, `fillDateField` to `fillTx` :998-1168,
//! `fillField` :1170, `fillWidgetAnnots` :1193, `setupFillFonts` :1258, `FillForm` :1300 and
//! `fillFormPages` :1357; export.go: the `*ValueAndLock` lookups :156-227; form.go:
//! `forEachChoiceWidget` to `deleteChoiceAP` :1687-1731, `lockFormField` :2015,
//! `unlockFormField` :2193 and `updateFieldLock` :2204; primitives/checkBox.go:
//! `CalcCheckBoxASNames` :761; pkg/api/form.go: `dropFormRights` :577). The appearances of text
//! and date fields are in `ap_text.rs`, those of choice fields in `ap_choice.rs`, their fonts in
//! `da.rs`.
//!
//! The values come from a typed [`Form`], as the JSON branch of `FillDetails` reads them from the
//! decoded one, so there is no data format or callback. A field without an entry in the form is
//! left alone, as in Go. There are no images and no `NeedAppearances` here.
//!
//! Go changes the field dictionary and the kids through the maps that it holds. Here the field
//! dictionary is a copy that the fill changes and stores back when a field changed; a kid that is
//! a reference is changed in the table, a direct kid inside the copy. A field whose kid is the
//! field itself is stored back after its kids, so the kid's changes are lost.
//!
//! Where Go takes the first key of a dictionary in map order (which is random), this port takes
//! the first key in byte order: the state of a radio button widget that `AS` is set from
//! (`fillRadioButtons`), the legacy state name of `matchingRadioButtonState`; and the last one
//! for the "yes" state of a check box (`CalcCheckBoxASNames`). They are the same as Go's when a
//! widget has one state other than `Off`.

use super::Form;
use super::ap_choice::{ensure_combo_box_ap, ensure_list_box_ap};
use super::ap_text::{Input, ensure_date_field_ap, ensure_text_field_ap};
use super::da::{Fonts, setup_fill_fonts};
use super::export::{extract_date_format, locate_apn};
use super::field::{
    Cx, fields, flags, form_field_flags, get_v, inherited_field_flags, is_field,
    is_radio_button_group, lossy, parse_choice_options, parse_options, parse_string_literal_array,
};
use crate::annotation::AnnotationType;
use crate::env::WriteEnv;
use crate::error::Error;
use crate::font::dict;
use crate::model::{Context, EntryObject, XRefTable};
use crate::object::string::decode_name;
use crate::object::text::escaped_utf16_string;
use crate::object::{Dict, Object, Ref};
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

/// The state name of an unchecked button.
const OFF: &[u8] = b"Off";

/// The ledger charge of one field that has been filled: its entry in the set of the fields done.
const FIELD_DONE_BYTES: u64 = 48;

/// `FieldType`: the kind of field that the fill asks the form for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldType {
    Text,
    Date,
    CheckBox,
    RadioButtonGroup,
    ComboBox,
    ListBox,
}

/// What the fill takes from the form for one field: its values and whether it is to be locked.
type Details = Option<(Vec<String>, bool)>;

/// Whether the field of `id` and `name` is the one that the form entry `(entry_id, entry_name)`
/// stands for: the same id, or the same name if there is one.
fn same_field(entry_id: &str, entry_name: &str, id: &str, name: &str) -> bool {
    entry_id == id || (!name.is_empty() && entry_name == name)
}

impl Form {
    /// `textFieldValueAndLock`.
    fn text_field_value_and_lock(&self, id: &str, name: &str) -> Option<(&str, bool)> {
        for t in &self.text_fields {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.value.as_str(), t.locked));
            }
        }
        None
    }

    /// `dateFieldValueAndLock`.
    fn date_field_value_and_lock(&self, id: &str, name: &str) -> Option<(&str, bool)> {
        for t in &self.date_fields {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.value.as_str(), t.locked));
            }
        }
        None
    }

    /// `checkBoxValueAndLock`.
    fn check_box_value_and_lock(&self, id: &str, name: &str) -> Option<(bool, bool)> {
        for t in &self.check_boxes {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.value, t.locked));
            }
        }
        None
    }

    /// `radioButtonGroupValueAndLock`.
    fn radio_button_group_value_and_lock(&self, id: &str, name: &str) -> Option<(&str, bool)> {
        for t in &self.radio_button_groups {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.value.as_str(), t.locked));
            }
        }
        None
    }

    /// `comboBoxValueAndLock`.
    fn combo_box_value_and_lock(&self, id: &str, name: &str) -> Option<(&str, bool)> {
        for t in &self.combo_boxes {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.value.as_str(), t.locked));
            }
        }
        None
    }

    /// `listBoxValuesAndLock`.
    fn list_box_values_and_lock(&self, id: &str, name: &str) -> Option<(&[String], bool)> {
        for t in &self.list_boxes {
            if same_field(&t.id, &t.name, id, name) {
                return Some((t.values.as_slice(), t.locked));
            }
        }
        None
    }

    /// `FillDetails` (the JSON branch): the values of the field of `id` and `name` and whether it
    /// is to be locked, `None` if the form has no such field. A check box has `t` or `f`.
    pub(super) fn fill_details(&self, id: &str, name: &str, ft: FieldType) -> Details {
        let one = |v: &str| vec![v.to_string()];
        match ft {
            FieldType::CheckBox => {
                let (v, lock) = self.check_box_value_and_lock(id, name)?;
                Some((one(if v { "t" } else { "f" }), lock))
            }
            FieldType::RadioButtonGroup => {
                let (v, lock) = self.radio_button_group_value_and_lock(id, name)?;
                Some((one(v), lock))
            }
            FieldType::ComboBox => {
                let (v, lock) = self.combo_box_value_and_lock(id, name)?;
                Some((one(v), lock))
            }
            FieldType::ListBox => {
                let (v, lock) = self.list_box_values_and_lock(id, name)?;
                Some((v.to_vec(), lock))
            }
            FieldType::Date => {
                let (v, lock) = self.date_field_value_and_lock(id, name)?;
                Some((one(v), lock))
            }
            FieldType::Text => {
                let (v, lock) = self.text_field_value_and_lock(id, name)?;
                Some((one(v), lock))
            }
        }
    }
}

/// `lockFormField`: sets the read only flag of `d`.
fn lock_form_field(x: &mut XRefTable, d: &mut Dict) -> Result<(), Error> {
    let ff = inherited_field_flags(x, d)?;
    d.set(b"Ff", Object::Integer(ff.unwrap_or(0) | flags::READ_ONLY));
    Ok(())
}

/// `unlockFormField`: clears the read only flag of `d`, if the field has flags.
fn unlock_form_field(x: &mut XRefTable, d: &mut Dict) -> Result<(), Error> {
    if let Some(ff) = inherited_field_flags(x, d)? {
        d.set(b"Ff", Object::Integer(ff & !flags::READ_ONLY));
    }
    Ok(())
}

/// `updateFieldLock`: makes the field `d` locked or unlocked, as `lock` says, if it is not so
/// already (`locked`). Returns whether it changed.
fn update_field_lock(
    x: &mut XRefTable,
    d: &mut Dict,
    locked: bool,
    lock: bool,
) -> Result<bool, Error> {
    if locked == lock {
        return Ok(false);
    }
    if lock {
        lock_form_field(x, d)?;
    } else {
        unlock_form_field(x, d)?;
    }
    Ok(true)
}

/// `CalcCheckBoxASNames`: the "off" and the "yes" state of the check box widget `d`, from the
/// states of its down (else normal) appearance. The "yes" state is the one other than `Off`
/// that is last in byte order (Go's is the last one in map order, which is random if there are
/// several), `Yes` if there is none.
pub(super) fn calc_check_box_as_names(
    x: &mut XRefTable,
    d: &Dict,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let Some(ap) = d.find(b"AP").cloned() else {
        return Err(Error::Corrupt(
            "corrupt form field: missing entry \"AP\"".to_string(),
        ));
    };
    let ap = x.dereference_dict(&ap)?.cloned().unwrap_or_default();
    let Some(n) = ap.find(b"D").or_else(|| ap.find(b"N")).cloned() else {
        return Err(Error::Corrupt(
            "corrupt form field: missing entries \"N\" and \"N\"".to_string(),
        ));
    };
    let states = x.dereference_dict(&n)?.cloned().unwrap_or_default();
    let mut yes_name = b"Yes".to_vec();
    for (k, _) in states.iter() {
        if k.as_slice() != OFF {
            yes_name.clone_from(k);
        }
    }
    Ok((OFF.to_vec(), yes_name))
}

/// The number of kids that the direct `Kids` array of `d` has.
fn kid_count(d: &Dict) -> usize {
    d.array_entry(b"Kids").map_or(0, Vec::len)
}

/// Kid `i` of `d`, null if there is none.
fn kid_at(d: &Dict, i: usize) -> Object {
    let kid = d.array_entry(b"Kids").and_then(|kids| kids.get(i));
    kid.cloned().unwrap_or(Object::Null)
}

/// `DereferenceDict` of kid `i` of `d`, as a copy. Null is an empty dictionary, as Go's nil map.
fn kid_dict(x: &mut XRefTable, d: &Dict, i: usize) -> Result<Dict, Error> {
    let kid = kid_at(d, i);
    let dict = x
        .dereference_dict(&kid)
        .map_err(|e| e.context(format!("kid {}: dereference", i + 1)))?;
    Ok(dict.cloned().unwrap_or_default())
}

/// Sets the name entry `key` of kid `i` of `d`: in the table if the kid is a reference, in `d`
/// if it is a direct dictionary.
fn set_kid_name(
    x: &mut XRefTable,
    d: &mut Dict,
    i: usize,
    key: &[u8],
    value: &[u8],
) -> Result<(), Error> {
    let name = Object::Name(value.to_vec());
    let target = match d.array_entry(b"Kids").and_then(|kids| kids.get(i)) {
        Some(Object::Ref(r)) => Some(*r),
        _ => None,
    };
    if let Some(r) = target {
        if let Some(kid) = x.dereference_dict_mut(r)? {
            kid.set(key, name);
        }
    } else if let Some(Object::Array(kids)) = d.find_mut(b"Kids")
        && let Some(Object::Dict(kid)) = kids.get_mut(i)
    {
        kid.set(key, name);
    }
    Ok(())
}

/// `locateAPN` of kid `i` of `d`: the appearance states of the widget, none for a single
/// appearance stream.
fn kid_states(x: &mut XRefTable, d: &Dict, i: usize) -> Result<Dict, Error> {
    let kid = kid_dict(x, d, i)?;
    let msg = format!("kid {}: appearance", i + 1);
    let states = locate_apn(x, &kid).map_err(|e| e.context(msg))?;
    Ok(states.unwrap_or_default())
}

/// `matchingRadioButtonState`: the state of `d` that is `v_new` and the first one whose decoded
/// name is (the legacy one) or whose text in the export is; empty for none.
fn matching_radio_button_state(d: &Dict, v_new: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut legacy = Vec::new();
    for (k, _) in d.iter() {
        if k.as_slice() == v_new {
            return (k.clone(), legacy);
        }
        if !legacy.is_empty() {
            continue;
        }
        if decode_name(k).is_ok_and(|s| *s == *v_new)
            || String::from_utf8_lossy(k).as_bytes() == v_new
        {
            legacy.clone_from(k);
        }
    }
    (Vec::new(), legacy)
}

/// `radioButtonState`: the state of the group `d` that `v_new` names, the legacy one if there is
/// no other, else `v_new`.
fn radio_button_state(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &Dict,
    v_new: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut legacy = Vec::new();
    for i in 0..kid_count(d) {
        cx.check()?;
        let states = kid_states(x, d, i)?;
        let (n, legacy_name) = matching_radio_button_state(&states, v_new);
        if !n.is_empty() {
            return Ok(n);
        }
        if legacy.is_empty() {
            legacy = legacy_name;
        }
    }
    if legacy.is_empty() {
        return Ok(v_new.to_vec());
    }
    Ok(legacy)
}

/// `fillRadioButtons`: sets `AS` of the kids of `d`: `v` for those that have that state, `Off`
/// for the others (those with states other than `Off`).
pub(super) fn fill_radio_buttons(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    v: &[u8],
) -> Result<(), Error> {
    for i in 0..kid_count(d) {
        cx.check()?;
        let states = kid_states(x, d, i)?;
        let Some((k, _)) = states.iter().find(|(k, _)| k.as_slice() != OFF) else {
            continue;
        };
        let state = if k.as_slice() == v { v } else { OFF };
        set_kid_name(x, d, i, b"AS", state)?;
    }
    Ok(())
}

/// `fillRadioButtonGroup`.
pub(super) fn fill_radio_button_group(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    opts: &[String],
    locked: bool,
    ok: &mut bool,
) -> Result<(), Error> {
    let Some((vv, lock)) = form.fill_details(id, name, FieldType::RadioButtonGroup) else {
        return Ok(());
    };

    if update_field_lock(x, d, locked, lock)? {
        *ok = true;
    }

    let mut v_new = vv.into_iter().next().unwrap_or_default();
    if let Some(i) = opts.iter().position(|o| *o == v_new) {
        v_new = i.to_string();
    }

    let (n, _) = x
        .dereference_name_entry(d, b"V")
        .map_err(|e| e.context(format!("radio button group {id}")))?;
    if n.is_none() && v_new.is_empty() {
        return Ok(());
    }

    // The export gives a name that is not UTF-8 with U+FFFD, so its text again is no change.
    let unchanged = |n: &Vec<u8>| std::str::from_utf8(n).is_err() && lossy(n) == v_new;
    if n.as_ref().is_some_and(unchanged) {
        return Ok(());
    }

    let v = radio_button_state(x, cx, d, v_new.as_bytes())?;
    if n.as_deref() == Some(v.as_slice()) {
        return Ok(());
    }

    d.set(b"V", Object::Name(v.clone()));
    fill_radio_buttons(x, cx, d, &v)?;
    *ok = true;
    Ok(())
}

/// `fillCheckBox`.
pub(super) fn fill_check_box(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    locked: bool,
    ok: &mut bool,
) -> Result<(), Error> {
    let Some((vv, lock)) = form.fill_details(id, name, FieldType::CheckBox) else {
        return Ok(());
    };

    if update_field_lock(x, d, locked, lock)? {
        *ok = true;
    }

    let v_new = vv.first().is_some_and(|s| s.starts_with(['t', 'T']));
    let (n, _) = x
        .dereference_name_entry(d, b"V")
        .map_err(|e| e.context(format!("checkbox {id}")))?;
    let v_old = n.is_some_and(|n| !n.is_empty() && n != OFF);
    if v_new == v_old {
        return Ok(());
    }

    let v = if v_new { b"Yes".as_slice() } else { OFF };
    d.set(b"V", Object::Name(v.to_vec()));

    let kids = kid_count(d);
    if kids == 0 {
        if d.find(b"AS").is_some() {
            let (off, yes) = calc_check_box_as_names(x, d).map_err(|e| e.context("appearance"))?;
            let state = if v == OFF { off } else { yes };
            d.set(b"AS", Object::Name(state.clone()));
            d.set(b"V", Object::Name(state));
        }
        *ok = true;
        return Ok(());
    }

    // `checkBoxWidgets` dereferences all of them before the first one is changed.
    for i in 0..kids {
        cx.check()?;
        kid_dict(x, d, i)?;
    }
    for i in 0..kids {
        cx.check()?;
        let widget = kid_dict(x, d, i)?;
        if widget.find(b"AS").is_none() {
            continue;
        }
        let (off, yes) = calc_check_box_as_names(x, &widget)
            .map_err(|e| e.context(format!("kid {}: appearance", i + 1)))?;
        let state = if v == OFF { off } else { yes };
        set_kid_name(x, d, i, b"AS", &state)?;
        d.set(b"V", Object::Name(state));
    }

    *ok = true;
    Ok(())
}

/// `fillBtn`: a check box or a radio button group. A pushbutton is left alone.
fn fill_btn(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    locked: bool,
    ok: &mut bool,
) -> Result<(), Error> {
    let ff = inherited_field_flags(x, d)?;
    if ff.is_some_and(|f| f & flags::PUSHBUTTON != 0) {
        return Ok(());
    }

    let opts = parse_options(x, cx, d)?;

    if is_radio_button_group(ff) {
        fill_radio_button_group(x, cx, form, d, id, name, &opts, locked, ok)
    } else {
        fill_check_box(x, cx, form, d, id, name, locked, ok)
    }
}

/// Stores the changed kid `i` of `d`: in the table if the kid is a reference, in `d` if it is a
/// direct dictionary.
fn set_kid(x: &mut XRefTable, d: &mut Dict, i: usize, kid: Dict) -> Result<(), Error> {
    let target = match d.array_entry(b"Kids").and_then(|kids| kids.get(i)) {
        Some(Object::Ref(r)) => Some(*r),
        _ => None,
    };
    if let Some(r) = target {
        if let Some(stored) = x.dereference_dict_mut(r)? {
            *stored = kid;
        }
    } else if let Some(Object::Array(kids)) = d.find_mut(b"Kids")
        && let Some(slot) = kids.get_mut(i)
    {
        *slot = Object::Dict(kid);
    }
    Ok(())
}

/// `fillTx` with `fillTextField` and `fillDateField`: sets the value of the text or date field
/// `d` and makes or refreshes the appearances of its widgets.
fn fill_tx(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    locked: bool,
    ff: Option<i64>,
    fonts: &mut Fonts,
    ok: &mut bool,
) -> Result<(), Error> {
    let df = extract_date_format(x, d)?;
    let v_old = get_v(x, cx, d)?;

    let ft = if df.is_some() {
        FieldType::Date
    } else {
        FieldType::Text
    };
    let Some((vv, lock)) = form.fill_details(id, name, ft) else {
        return Ok(());
    };

    if update_field_lock(x, d, locked, lock)? {
        *ok = true;
    }

    let v_new = vv.into_iter().next().unwrap_or_default();
    if v_new == v_old {
        return Ok(());
    }
    let v = escaped_utf16_string(v_new.as_bytes())?;
    d.set(b"V", Object::String(v));

    let mut input = Input {
        value: &v_new,
        da: None,
        multiline: false,
        comb: false,
        max_len: 0,
    };
    if ft == FieldType::Text {
        input.multiline = ff.is_some_and(|f| f & flags::MULTILINE != 0);
        input.comb = ff.is_some_and(|f| f & flags::COMB != 0);
        let (max_len, _) = x.dereference_integer_entry(d, b"MaxLen")?;
        input.max_len = max_len.unwrap_or(0);
    }
    let (da, _) = x
        .dereference_string_entry(d, b"DA")
        .map_err(|e| e.context("entry DA"))?;
    input.da = da.as_deref();
    let ensure = if ft == FieldType::Date {
        ensure_date_field_ap
    } else {
        ensure_text_field_ap
    };

    let kids = kid_count(d);
    if kids == 0 {
        ensure(x, cx, d, &input, fonts).map_err(|e| e.context("appearance"))?;
        *ok = true;
        return Ok(());
    }
    for i in 0..kids {
        let mut kid = kid_dict(x, d, i)?;
        ensure(x, cx, &mut kid, &input, fonts)
            .map_err(|e| e.context(format!("kid {}: appearance", i + 1)))?;
        set_kid(x, d, i, kid)?;
        *ok = true;
    }
    Ok(())
}

/// `forEachChoiceWidget`: `f` on every widget of the choice field `d`, which is `d` itself if it
/// has no kids. A kid that is a reference is changed in the table, a direct one in the `Kids`
/// array that holds it.
fn for_each_choice_widget(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    d: &mut Dict,
    mut f: impl FnMut(&mut XRefTable, &mut Dict) -> Result<(), Error>,
) -> Result<(), Error> {
    let entry = d.find(b"Kids").cloned();
    let kids = match &entry {
        Some(o) => x
            .dereference_array(o)
            .map_err(|e| e.context("entry Kids"))?
            .cloned(),
        None => None,
    };
    let kids = kids.unwrap_or_default();
    if kids.is_empty() {
        return f(x, d);
    }
    for (i, o) in kids.iter().enumerate() {
        cx.check()?;
        let widget = x
            .dereference_dict(o)
            .map_err(|e| e.context(format!("kid {}: dereference", i + 1)))?;
        let Some(mut widget) = widget.filter(|w| !w.is_empty()).cloned() else {
            continue;
        };
        f(x, &mut widget).map_err(|e| e.context(format!("kid {}", i + 1)))?;
        if let Object::Ref(r) = *o {
            if let Some(stored) = x.dereference_dict_mut(r)? {
                *stored = widget;
            }
            continue;
        }
        let array = match entry {
            Some(Object::Ref(r)) => match x.entry_mut(r.num).map(|e| &mut e.object) {
                Some(Some(EntryObject::Obj(a))) => Some(a),
                _ => None,
            },
            _ => d.find_mut(b"Kids"),
        };
        if let Some(Object::Array(a)) = array
            && let Some(slot) = a.get_mut(i)
        {
            *slot = Object::Dict(widget);
        }
    }
    Ok(())
}

/// `fillComboBox`. As in Go, a new value alone changes no appearance: one is made when the field
/// gets locked, and removed when it gets unlocked.
fn fill_combo_box(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    opts: &[String],
    locked: bool,
    fonts: &mut Fonts,
    ok: &mut bool,
) -> Result<(), Error> {
    let Some((vv, lock)) = form.fill_details(id, name, FieldType::ComboBox) else {
        return Ok(());
    };
    let (da, _) = x
        .dereference_string_entry(d, b"DA")
        .map_err(|e| e.context("entry DA"))?;

    let v_new = vv.into_iter().next().unwrap_or_default();
    if update_field_lock(x, d, locked, lock)? {
        let done = if lock {
            for_each_choice_widget(x, cx, d, |x, w| {
                ensure_combo_box_ap(x, cx, w, &v_new, da.as_deref(), fonts)
            })
        } else {
            for_each_choice_widget(x, cx, d, |_, w| {
                w.delete(b"AP");
                Ok(())
            })
        };
        done.map_err(|e| e.context("appearance"))?;
        *ok = true;
    }

    let (v_old, _) = x
        .dereference_string_entry(d, b"V")
        .map_err(|e| e.context("entry V"))?;
    if v_new == v_old.unwrap_or_default() {
        return Ok(());
    }

    let v = escaped_utf16_string(v_new.as_bytes())?;
    if let Some(i) = opts.iter().position(|o| *o == v_new) {
        d.set(b"I", Object::Array(vec![Object::Integer(i as i64)]));
        d.set(b"V", Object::String(v));
    } else {
        d.delete(b"I");
        d.delete(b"V");
    }
    *ok = true;
    Ok(())
}

/// `updateListBoxValues`: sets `V` and `I` of `d` to the values `v_new` (the first one unless
/// `multi`) and returns the positions of those that are options.
pub(super) fn update_list_box_values(
    cx: &Cx<'_>,
    multi: bool,
    d: &mut Dict,
    opts: &[String],
    v_new: &[String],
) -> Result<Vec<usize>, Error> {
    let take = if multi { v_new.len() } else { 1 };
    let mut ind = Vec::new();
    let mut strings = Vec::new();
    for v in v_new.iter().take(take) {
        cx.check()?;
        strings.push(Object::String(escaped_utf16_string(v.as_bytes())?));
        if let Some(i) = opts.iter().position(|o| o == v) {
            ind.push(i);
        }
    }
    let value = if multi {
        (!strings.is_empty()).then(|| Object::Array(strings))
    } else {
        strings.pop().filter(|_| !ind.is_empty())
    };
    if let Some(value) = value {
        let indices = ind.iter().map(|&i| Object::Integer(i as i64)).collect();
        d.set(b"I", Object::Array(indices));
        d.set(b"V", value);
    } else {
        d.delete(b"I");
        d.delete(b"V");
    }
    Ok(ind)
}

/// `fillListBox`. A field that was locked keeps its values.
fn fill_list_box(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    opts: &[String],
    locked: bool,
    ff: Option<i64>,
    fonts: &mut Fonts,
    ok: &mut bool,
) -> Result<(), Error> {
    let Some((v_new, lock)) = form.fill_details(id, name, FieldType::ListBox) else {
        return Ok(());
    };

    let multi = ff.is_some_and(|f| f & flags::MULTISELECT != 0);
    let v_old = if multi {
        parse_string_literal_array(x, cx, d, b"V")?
    } else {
        let (v, _) = x
            .dereference_string_entry(d, b"V")
            .map_err(|e| e.context("entry V"))?;
        v.into_iter().collect()
    };

    if update_field_lock(x, d, locked, lock)? {
        *ok = true;
    }
    if locked || v_old == v_new {
        return Ok(());
    }

    let ind = update_list_box_values(cx, multi, d, opts, &v_new)?;
    let (da, _) = x
        .dereference_string_entry(d, b"DA")
        .map_err(|e| e.context("entry DA"))?;
    for_each_choice_widget(x, cx, d, |x, w| {
        ensure_list_box_ap(x, cx, w, opts, &ind, da.as_deref(), fonts)
    })
    .map_err(|e| e.context("appearance"))?;
    *ok = true;
    Ok(())
}

/// `fillCh`: a combo box or a list box.
fn fill_ch(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    locked: bool,
    ff: Option<i64>,
    fonts: &mut Fonts,
    ok: &mut bool,
) -> Result<(), Error> {
    let opts = parse_choice_options(x, cx, d)?;

    if ff.is_some_and(|f| f & flags::COMBO != 0) {
        fill_combo_box(x, cx, form, d, id, name, &opts, locked, fonts, ok)
    } else {
        fill_list_box(x, cx, form, d, id, name, &opts, locked, ff, fonts, ok)
    }
}

/// `fillField`: the field `d` of type `ft`.
fn fill_field(
    x: &mut XRefTable,
    cx: &Cx<'_>,
    form: &Form,
    d: &mut Dict,
    id: &str,
    name: &str,
    ft: &[u8],
    locked: bool,
    ff: Option<i64>,
    fonts: &mut Fonts,
    ok: &mut bool,
) -> Result<(), Error> {
    match ft {
        b"Btn" => fill_btn(x, cx, form, d, id, name, locked, ok),
        b"Ch" => fill_ch(x, cx, form, d, id, name, locked, ff, fonts, ok),
        b"Tx" => fill_tx(x, cx, form, d, id, name, locked, ff, fonts, ok),
        _ => Ok(()),
    }
}

/// The `FT` of the field `d`, for a field that `is_field` found none for.
fn field_type(x: &mut XRefTable, d: &Dict, id: &str) -> Result<Vec<u8>, Error> {
    let (ft, _) = x
        .dereference_name_entry(d, b"FT")
        .map_err(|e| e.context(format!("field {id}: entry FT")))?;
    ft.ok_or_else(|| Error::Corrupt(format!("corrupt form field {id}: missing entry FT")))
}

/// `fillWidgetAnnots`: the fields of the `count` widgets of `page`, each field once.
fn fill_widget_annots(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    form: &Form,
    fields: &[Object],
    done: &mut BTreeSet<Ref>,
    page: i64,
    count: usize,
    ok: &mut bool,
    fonts: &mut Fonts,
) -> Result<(), Error> {
    for j in 0..count {
        cx.check()?;
        let widget = x
            .vstate
            .page_annots
            .get(&page)
            .and_then(|m| m.get(&AnnotationType::Widget))
            .and_then(|a| a.ind_refs.get(j))
            .copied();
        let Some(mut ind_ref) = widget else {
            break;
        };

        let fi = is_field(x, cx, ind_ref, fields).map_err(|e| e.context("resolve field"))?;
        let Some(fi) = fi else {
            continue;
        };
        let (id, name) = (fi.id.as_str(), fi.name.as_str());

        if let Some(r) = fi.ind_ref {
            if done.contains(&r) {
                continue;
            }
            cx.charge(FIELD_DONE_BYTES)?;
            done.insert(r);
            ind_ref = r;
        }

        let msg = format!("field {id} obj#{}: dereference", ind_ref.num);
        let Some(mut d) = x
            .dereference_dict_ref(ind_ref)
            .map_err(|e| e.context(msg))?
            .cloned()
            .filter(|d| !d.is_empty())
        else {
            continue;
        };

        let (ff, locked) = form_field_flags(x, &d).map_err(|e| e.context(format!("field {id}")))?;

        let ft = match &fi.ft {
            Some(ft) => ft.clone(),
            None => field_type(x, &d, id)?,
        };

        let mut dirty = false;
        fill_field(
            x, cx, form, &mut d, id, name, &ft, locked, ff, fonts, &mut dirty,
        )
        .map_err(|e| e.context(format!("field {id}")))?;
        if dirty {
            *ok = true;
            if let Some(stored) = x.dereference_dict_mut(ind_ref)? {
                *stored = d;
            }
        }
    }

    Ok(())
}

/// `fillFormPages`: the fields of the widgets of each page that has some.
fn fill_form_pages(
    x: &mut XRefTable,
    cx: &mut Cx<'_>,
    form: &Form,
    fields: &[Object],
    fonts: &mut Fonts,
) -> Result<bool, Error> {
    let mut done = BTreeSet::new();
    let mut ok = false;
    let mut next = 1;
    while next <= x.page_count {
        cx.check()?;
        // Go visits every page number; the others have no widgets.
        let Some((&page, annots)) = x.vstate.page_annots.range(next..=x.page_count).next() else {
            break;
        };
        let count = annots
            .get(&AnnotationType::Widget)
            .map_or(0, |a| a.ind_refs.len());
        fill_widget_annots(x, cx, form, fields, &mut done, page, count, &mut ok, fonts)
            .map_err(|e| e.context(format!("page {page}")))?;
        let Some(n) = page.checked_add(1) else {
            break;
        };
        next = n;
    }
    cx.check()?;
    Ok(ok)
}

/// `FillForm`: sets the fields of the form of `ctx` to the values of `form`, and locks or unlocks
/// them as `form` says. A field is found by its `id` (the object numbers of its names, joined by
/// dots) or, if it has one, its `name`, as `export_form` gives them. The widgets of a text, date
/// or list box field get an appearance stream that shows the value, those of a combo box one when
/// the fill locks it. A text or date field that needs glyphs that its core font lacks is shown in
/// Roboto. Returns whether anything changed.
///
/// The document has to be read and validated, which sets the form, the page count and the
/// widgets of the pages. A caller that wants a signed or rights-bearing document filled calls
/// [`XRefTable::remove_signature`] and [`drop_form_rights`] first.
///
/// `env` gives the random letters of the subset prefix of a font that the fill embeds.
///
/// # Errors
/// [`Error::Cancelled`] (checked per page, per widget and per option), the errors of the lookups
/// and of the fonts with the page, the field and the entry as context, the cycle and recursion
/// errors of the field tree, [`Error::Alloc`] and the ledger's.
pub fn fill_form(
    ctx: &mut Context,
    form: &Form,
    env: &WriteEnv,
    cancel: &AtomicBool,
) -> Result<bool, Error> {
    let roboto = ctx.optimize.as_ref().and_then(|o| o.roboto_font_obj);
    let mut fonts = Fonts::new(roboto, env.random);
    let x = &mut ctx.xref;
    let mut cx = Cx::new(x.mem(), cancel);
    cx.check()?;

    let fields = fields(x).map_err(|e| e.context("AcroForm Fields"))?;
    cx.check()?;

    setup_fill_fonts(x, &cx, &mut fonts).map_err(|e| e.context("form fonts: setup"))?;
    cx.check()?;

    let ok = fill_form_pages(x, &mut cx, form, &fields, &mut fonts)?;
    dict::update_userfonts(x, &fonts.used, cancel).map_err(|e| e.context("form fonts: update"))?;
    cx.check()?;
    Ok(ok)
}

/// `dropFormRights`: removes `Perms` from the catalog and `XFA` from the form, whether or not the
/// form is signed. A fill rewrites the whole file, so a usage rights signature can no longer
/// verify, and an XFA stream would still hold the old values. The catalog gets the form as its
/// (direct) `AcroForm`.
pub fn drop_form_rights(ctx: &mut Context) {
    let x = &mut ctx.xref;
    let Ok(root) = x.catalog_mut() else {
        return;
    };
    root.delete(b"Perms");
    let Some(form) = x.form.as_mut() else {
        return;
    };
    form.delete(b"XFA");
    let form = form.clone();
    if let Ok(root) = x.catalog_mut() {
        root.set(b"AcroForm", Object::Dict(form));
    }
}
