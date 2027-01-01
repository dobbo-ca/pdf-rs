//! Ports of the fill tests of Go's form package (fill_test.go: the radio button, lookup and
//! error context cases; fill_checkbox_test.go; ghsa_gx4m_7r76_vpww_test.go) and of
//! api/test/form_rights_test.go, and the tests of `CalcCheckBoxASNames`, `RemoveSignature` and
//! `dropFormRights`.
//!
//! The in-memory documents are tables as in `tests.rs`. The widgets of the pages that validation
//! records are set by hand.

use super::da::{Fonts, setup_fill_fonts};
use super::export::fields_for_annots;
use super::field::{Cx, get_v, inherited_field_type, is_field, parse_choice_options};
use super::fill::{
    FieldType, calc_check_box_as_names, fill_check_box, fill_radio_button_group,
    fill_radio_buttons, update_list_box_values,
};
use super::tests::{ap, dict, put, r, refs, table, widget};
use super::*;
use crate::annotation::{Annot, AnnotationType, PgAnnots};
use crate::api;
use crate::config::{Cmd, Config};
use crate::env::WriteEnv;
use crate::error::Error;
use crate::ledger::Bytes;
use crate::model::{Context, Entry, Version, XRefTable};
use crate::object::string::encode_name;
use crate::object::{Dict, Object, Ref};
use crate::write::RedundantObjs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A context around the table `x`.
fn context(x: XRefTable) -> Context {
    let mut ctx = Context::new(0, Config::default()).unwrap();
    ctx.xref = x;
    ctx
}

/// Records the objects `nums` as the widgets of the page `page`, as validation does.
fn set_widgets(x: &mut XRefTable, page: i64, nums: &[i64]) {
    let annot = Annot {
        ind_refs: nums.iter().map(|n| r(*n)).collect(),
        ..Annot::default()
    };
    let mut pg = PgAnnots::new();
    pg.insert(AnnotationType::Widget, annot);
    x.vstate.page_annots.insert(page, pg);
}

fn fill(ctx: &mut Context, form: &Form) -> Result<bool, Error> {
    fill_form(ctx, form, &WriteEnv::parity(), &AtomicBool::new(false))
}

/// The name entry `key` of the object `num`.
fn name_of(x: &mut XRefTable, num: i64, key: &[u8]) -> Option<Vec<u8>> {
    let d = x.dereference_dict_ref(r(num)).unwrap().unwrap();
    d.name_entry(key).map(<[u8]>::to_vec)
}

/// The `Ff` of the object `num`.
fn flags_of(x: &mut XRefTable, num: i64) -> Option<i64> {
    let d = x.dereference_dict_ref(r(num)).unwrap().unwrap();
    d.int_entry(b"Ff")
}

fn check_box(id: &str, value: bool, locked: bool) -> CheckBox {
    CheckBox {
        id: id.to_string(),
        name: id.to_string(),
        value,
        locked,
        ..CheckBox::default()
    }
}

fn radio(id: &str, value: &str) -> RadioButtonGroup {
    RadioButtonGroup {
        id: id.to_string(),
        name: id.to_string(),
        value: value.to_string(),
        ..RadioButtonGroup::default()
    }
}

/// A check box widget, unchecked, with the appearance states `states`.
fn check_box_widget(states: &[&str]) -> Dict {
    widget(
        "Btn",
        "cb",
        &[
            ("V", Object::name("Off")),
            ("AS", Object::name("Off")),
            ("AP", ap(states)),
        ],
    )
}

/// A document with a check box (object 10) and a radio button group (object 20, kids 21 and 22
/// with the states `a` and `b`), all of them widgets of the first page.
fn form_table() -> XRefTable {
    let mut x = table(&[10, 20], &[&[10, 21, 22]]);
    put(&mut x, 10, check_box_widget(&["Off", "On"]));
    let group = dict(&[
        ("FT", Object::name("Btn")),
        ("T", Object::string("rg")),
        ("Ff", Object::Integer(flags::RADIO)),
        ("Kids", refs(&[21, 22])),
    ]);
    put(&mut x, 20, group);
    for (num, state) in [(21, "a"), (22, "b")] {
        let kid = dict(&[
            ("Parent", Object::Ref(r(20))),
            ("AS", Object::name("Off")),
            ("AP", ap(&["Off", state])),
        ]);
        put(&mut x, num, kid);
    }
    set_widgets(&mut x, 1, &[10, 21, 22]);
    x
}

/// `CalcCheckBoxASNames`: the "yes" state is the last one other than `Off` in byte order, `Yes`
/// without one; the down appearance wins over the normal one.
#[test]
fn check_box_as_names_rule() {
    let mut x = XRefTable::new(Config::default());
    let names = |x: &mut XRefTable, d: &Dict| calc_check_box_as_names(x, d).unwrap();
    let off = b"Off".to_vec();

    let d = dict(&[("AP", ap(&["Off", "A", "B"]))]);
    assert_eq!(names(&mut x, &d), (off.clone(), b"B".to_vec()));
    let d = dict(&[("AP", ap(&["B", "Off", "A"]))]);
    assert_eq!(names(&mut x, &d), (off.clone(), b"B".to_vec()));
    let d = dict(&[("AP", ap(&["Off", "Checked"]))]);
    assert_eq!(names(&mut x, &d), (off.clone(), b"Checked".to_vec()));
    let d = dict(&[("AP", ap(&["Off"]))]);
    assert_eq!(names(&mut x, &d), (off.clone(), b"Yes".to_vec()));

    // `D` takes precedence over `N`.
    let states = |s: &[&str]| match ap(s) {
        Object::Dict(mut d) => d.delete(b"N").unwrap(),
        _ => Object::Null,
    };
    let both = dict(&[("N", states(&["Off", "X"])), ("D", states(&["Off", "Y"]))]);
    let d = dict(&[("AP", Object::Dict(both))]);
    assert_eq!(names(&mut x, &d), (off, b"Y".to_vec()));
}

/// The errors of `CalcCheckBoxASNames`.
#[test]
fn check_box_as_names_errors() {
    let mut x = XRefTable::new(Config::default());
    let e = calc_check_box_as_names(&mut x, &Dict::default()).unwrap_err();
    assert!(e.to_string().contains("missing entry \"AP\""), "{e}");
    let d = dict(&[("AP", Object::Dict(Dict::default()))]);
    let e = calc_check_box_as_names(&mut x, &d).unwrap_err();
    assert!(e.to_string().contains("missing entries"), "{e}");
}

/// `TestFillCheckBoxWithKidWidgetUsesWidgetAP`.
#[test]
fn check_box_with_kid_widget_uses_widget_ap() {
    let mut x = XRefTable::new(Config::default());
    let cancel = AtomicBool::new(false);
    let cx = Cx::new(x.mem(), &cancel);
    let kid = dict(&[("AS", Object::name("Off")), ("AP", ap(&["Off", "Checked"]))]);
    put(&mut x, 1, kid);
    let mut field = dict(&[("V", Object::name("Off")), ("Kids", refs(&[1]))]);

    for (value, want) in [(true, "Checked"), (false, "Off")] {
        let form = Form {
            check_boxes: vec![check_box("agree", value, false)],
            ..Form::default()
        };
        let mut ok = false;
        fill_check_box(
            &mut x, &cx, &form, &mut field, "agree", "agree", false, &mut ok,
        )
        .unwrap();
        assert!(ok, "{want}");
        assert_eq!(field.name_entry(b"V"), Some(want.as_bytes()));
        assert_eq!(name_of(&mut x, 1, b"AS"), Some(want.as_bytes().to_vec()));
    }
}

/// `TestFillRadioButtonGroupPreservesStateNames`.
#[test]
fn radio_button_group_preserves_state_names() {
    const JOB: &str = "now only job";
    // The same name with its space spelled as `#20`, and as it is serialized.
    const LEGACY: &str = "now#20only#20job";
    const LEGACY_PDF: &str = "now#2320only#2320job";
    // (requested, states of the kids, options, V, V as serialized)
    let cases: [(&str, &[&str], &[&str], &str, &str); 5] = [
        (JOB, &[JOB], &[], JOB, LEGACY),
        ("A#42", &["A#42"], &[], "A#42", "A#2342"),
        (JOB, &[LEGACY], &[], LEGACY, LEGACY_PDF),
        (JOB, &[LEGACY, JOB], &[], JOB, LEGACY),
        (JOB, &["0", "1"], &["first", JOB], "1", "1"),
    ];

    for (requested, states, opts, want, want_pdf) in cases {
        let mut x = XRefTable::new(Config::default());
        let cancel = AtomicBool::new(false);
        let cx = Cx::new(x.mem(), &cancel);
        let kids: Vec<Object> = states
            .iter()
            .map(|s| Object::Dict(dict(&[("AP", ap(&["Off", *s]))])))
            .collect();
        let mut field = dict(&[("Kids", Object::Array(kids))]);
        let form = Form {
            radio_button_groups: vec![radio("1", requested)],
            ..Form::default()
        };
        let opts: Vec<String> = opts.iter().map(|o| o.to_string()).collect();

        let mut ok = false;
        fill_radio_button_group(
            &mut x, &cx, &form, &mut field, "1", "1", &opts, false, &mut ok,
        )
        .unwrap();
        assert!(ok, "{requested}");

        let v = field.name_entry(b"V").unwrap().to_vec();
        assert_eq!(v, want.as_bytes(), "{requested}");
        assert_eq!(&*encode_name(&v), want_pdf.as_bytes(), "{requested}");

        for (i, state) in states.iter().enumerate() {
            let kid = match field.array_entry(b"Kids").and_then(|k| k.get(i)) {
                Some(Object::Dict(kid)) => kid,
                _ => panic!("kid {i}"),
            };
            let has = state.as_bytes() == want.as_bytes();
            let want_as: &[u8] = if has { want.as_bytes() } else { b"Off" };
            assert_eq!(kid.name_entry(b"AS"), Some(want_as), "{requested} kid {i}");
        }
    }
}

/// `TestFillRadioButtonsAddsChildIndexAndPhase`.
#[test]
fn fill_radio_buttons_adds_child_index_and_phase() {
    let valid = Object::Dict(dict(&[("AP", ap(&["Off"]))]));
    let cases = [
        (Object::Integer(1), "kid 2: dereference"),
        (Object::Dict(Dict::default()), "kid 2: appearance"),
    ];
    for (kid, want) in cases {
        let mut x = XRefTable::new(Config::default());
        let cancel = AtomicBool::new(false);
        let cx = Cx::new(x.mem(), &cancel);
        let mut d = dict(&[("Kids", Object::Array(vec![valid.clone(), kid]))]);
        let e = fill_radio_buttons(&mut x, &cx, &mut d, b"Yes").unwrap_err();
        assert!(e.to_string().contains(want), "{want}: {e}");
    }
}

/// The last walk over the kids of a radio button group checks the cancel flag too.
#[test]
fn fill_radio_buttons_stops_at_the_cancel_flag() {
    let mut x = XRefTable::new(Config::default());
    let cancel = AtomicBool::new(true);
    let cx = Cx::new(x.mem(), &cancel);
    let kid = Object::Dict(dict(&[("AP", ap(&["Yes"]))]));
    let mut d = dict(&[("Kids", Object::Array(vec![kid]))]);
    let e = fill_radio_buttons(&mut x, &cx, &mut d, b"Yes").unwrap_err();
    assert_eq!(e.root(), &Error::Cancelled);
}

/// `TestChildWidgetHelpersAddKidDereferenceContext` (the check box case): the kid is named once.
#[test]
fn check_box_kid_dereference_context() {
    let mut x = XRefTable::new(Config::default());
    let cancel = AtomicBool::new(false);
    let cx = Cx::new(x.mem(), &cancel);
    let kids = Object::Array(vec![Object::Integer(1)]);
    let mut d = dict(&[("V", Object::name("Off")), ("Kids", kids)]);
    let form = Form {
        check_boxes: vec![check_box("7", true, false)],
        ..Form::default()
    };
    let e =
        fill_check_box(&mut x, &cx, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
    assert!(e.to_string().contains("kid 1: dereference"), "{e}");
    assert_eq!(e.to_string().matches("kid 1").count(), 1, "{e}");
}

/// `TestRootFillAppearanceErrorsIncludePhase` and the check box case of
/// `TestFormNameEntriesRejectWrongTypesWithoutPanic`: the `appearance` and `checkbox` contexts.
#[test]
fn check_box_error_contexts() {
    let mut x = XRefTable::new(Config::default());
    let cancel = AtomicBool::new(false);
    let cx = Cx::new(x.mem(), &cancel);
    let form = Form {
        check_boxes: vec![check_box("7", true, false)],
        ..Form::default()
    };
    let mut d = dict(&[("V", Object::name("Off")), ("AS", Object::name("Off"))]);
    let e =
        fill_check_box(&mut x, &cx, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
    assert_eq!(e.to_string().matches("appearance:").count(), 1, "{e}");

    let mut d = dict(&[("V", Object::Integer(1))]);
    let e =
        fill_check_box(&mut x, &cx, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
    assert!(e.to_string().contains("checkbox 7: "), "{e}");
    assert!(e.to_string().contains("expected name"), "{e}");
}

/// `TestFillDetailsMatchesUnnamedFieldsByID`: an empty name never matches, and the check box
/// value is `t` or `f`.
#[test]
fn fill_details_match_unnamed_fields_by_id() {
    let text = |id: &str, v: &str| TextField {
        id: id.to_string(),
        value: v.to_string(),
        ..TextField::default()
    };
    let date = |id: &str, v: &str| DateField {
        id: id.to_string(),
        value: v.to_string(),
        ..DateField::default()
    };
    let combo = |id: &str, v: &str| ComboBox {
        id: id.to_string(),
        value: v.to_string(),
        ..ComboBox::default()
    };
    let list = |id: &str, v: &str| ListBox {
        id: id.to_string(),
        values: vec![v.to_string()],
        ..ListBox::default()
    };
    let mut cb1 = check_box("1", false, false);
    let mut cb2 = check_box("2", true, false);
    cb1.name = String::new();
    cb2.name = String::new();
    let mut rb1 = radio("1", "a");
    let mut rb2 = radio("2", "b");
    rb1.name = String::new();
    rb2.name = String::new();
    let form = Form {
        text_fields: vec![text("1", "a"), text("2", "b")],
        date_fields: vec![date("1", "a"), date("2", "b")],
        check_boxes: vec![cb1, cb2],
        radio_button_groups: vec![rb1, rb2],
        combo_boxes: vec![combo("1", "a"), combo("2", "b")],
        list_boxes: vec![list("1", "a"), list("2", "b")],
    };

    let kinds = [
        (FieldType::Text, "b"),
        (FieldType::Date, "b"),
        (FieldType::CheckBox, "t"),
        (FieldType::RadioButtonGroup, "b"),
        (FieldType::ComboBox, "b"),
        (FieldType::ListBox, "b"),
    ];
    for (ft, want) in kinds {
        let (values, lock) = form.fill_details("2", "", ft).unwrap();
        assert_eq!(values, [want], "{ft:?}");
        assert!(!lock);
        assert!(form.fill_details("3", "", ft).is_none(), "{ft:?}");
        assert!(
            Form::default().fill_details("2", "", ft).is_none(),
            "{ft:?}"
        );
    }

    // A name matches when the id does not.
    let mut named = check_box("9", true, true);
    named.name = "agree".to_string();
    let form = Form {
        check_boxes: vec![named],
        ..Form::default()
    };
    let (values, lock) = form
        .fill_details("1", "agree", FieldType::CheckBox)
        .unwrap();
    assert_eq!((values, lock), (vec!["t".to_string()], true));
}

/// The fill sets a check box and a radio button group, and a second fill changes nothing.
#[test]
fn fill_sets_buttons() {
    let mut ctx = context(form_table());
    let form = Form {
        check_boxes: vec![check_box("10", true, false)],
        radio_button_groups: vec![radio("20", "b")],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));

    let x = &mut ctx.xref;
    assert_eq!(name_of(x, 10, b"V"), Some(b"On".to_vec()));
    assert_eq!(name_of(x, 10, b"AS"), Some(b"On".to_vec()));
    assert_eq!(name_of(x, 20, b"V"), Some(b"b".to_vec()));
    assert_eq!(name_of(x, 21, b"AS"), Some(b"Off".to_vec()));
    assert_eq!(name_of(x, 22, b"AS"), Some(b"b".to_vec()));

    assert_eq!(fill(&mut ctx, &form), Ok(false));

    // Back to the old values.
    let form = Form {
        check_boxes: vec![check_box("10", false, false)],
        radio_button_groups: vec![radio("20", "")],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));
    let x = &mut ctx.xref;
    assert_eq!(name_of(x, 10, b"V"), Some(b"Off".to_vec()));
    assert_eq!(name_of(x, 10, b"AS"), Some(b"Off".to_vec()));
}

/// A field is found by its name too, and one the form lacks is left alone.
#[test]
fn fill_finds_fields_by_name_and_skips_the_others() {
    let mut ctx = context(form_table());
    let mut cb = check_box("99", true, false);
    cb.name = "cb".to_string();
    let form = Form {
        check_boxes: vec![cb],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));
    assert_eq!(name_of(&mut ctx.xref, 10, b"V"), Some(b"On".to_vec()));
    assert_eq!(name_of(&mut ctx.xref, 20, b"V"), None);

    let mut ctx = context(form_table());
    assert_eq!(fill(&mut ctx, &Form::default()), Ok(false));
}

/// `updateFieldLock`: the lock of the form is set and cleared on the field.
#[test]
fn fill_locks_and_unlocks() {
    let mut ctx = context(form_table());
    let form = Form {
        check_boxes: vec![check_box("10", false, true)],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));
    assert_eq!(flags_of(&mut ctx.xref, 10), Some(flags::READ_ONLY));
    assert_eq!(fill(&mut ctx, &form), Ok(false));

    let form = Form {
        check_boxes: vec![check_box("10", false, false)],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));
    assert_eq!(flags_of(&mut ctx.xref, 10), Some(0));
}

/// A pushbutton has no value.
#[test]
fn fill_skips_pushbuttons() {
    let mut x = table(&[30], &[&[30]]);
    let push = widget("Btn", "p", &[("Ff", Object::Integer(flags::PUSHBUTTON))]);
    put(&mut x, 30, push);
    set_widgets(&mut x, 1, &[30]);
    let mut ctx = context(x);

    let entry = check_box("30", true, false);
    let form = Form {
        check_boxes: vec![entry],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(false));
}

/// The errors of a missing form and a cancelled flag.
#[test]
fn fill_without_form_and_cancelled() {
    let mut ctx = context(XRefTable::new(Config::default()));
    let e = fill(&mut ctx, &Form::default()).unwrap_err();
    assert!(
        e.to_string().contains("AcroForm Fields: no form available"),
        "{e}"
    );

    let mut ctx = context(form_table());
    let cancel = AtomicBool::new(true);
    let e = fill_form(&mut ctx, &Form::default(), &WriteEnv::parity(), &cancel).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
}

/// The walks under the export and the fill stop at a cancelled flag, not only their entry points.
#[test]
fn walks_honour_cancellation() {
    let mut x = form_table();
    let d = x.dereference_dict_ref(r(21)).unwrap().unwrap().clone();
    let fields = [Object::Ref(r(20))];
    let cancel = AtomicBool::new(true);
    let mut cx = Cx::new(x.mem(), &cancel);
    let mut fonts = Fonts::new(None, WriteEnv::parity().random);
    let errors = [
        is_field(&mut x, &cx, r(21), &fields).map(drop),
        inherited_field_type(&mut x, &cx, &d).map(drop),
        get_v(&mut x, &cx, &d).map(drop),
        fields_for_annots(&mut x, &mut cx, &fields, &fields).map(drop),
        setup_fill_fonts(&mut x, &cx, &mut fonts),
        crate::font::dict::update_userfonts(&mut x, &fonts.used, &cancel),
    ];
    for e in errors {
        let e = e.unwrap_err();
        assert!(matches!(e.root(), Error::Cancelled), "{e}");
    }
}

/// `TestGHSA_gx4m_7r76_vpww`: nothing in the fill scales with the page count or a page number,
/// and the widgets of a page number outside the document are not visited.
#[test]
fn fill_ignores_page_numbers_outside_the_document() {
    let mut x = form_table();
    x.page_count = i64::MAX;
    set_widgets(&mut x, i64::MAX, &[]);
    let mut ctx = context(x);
    let before = ctx.xref.mem().used();
    let form = Form {
        check_boxes: vec![check_box("10", true, false)],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(true));
    assert_eq!(ctx.xref.mem().used(), before);

    let mut x = form_table();
    x.vstate.page_annots.clear();
    set_widgets(&mut x, 2, &[10]);
    let mut ctx = context(x);
    assert_eq!(fill(&mut ctx, &form), Ok(false));
}

/// A table with a signed form: `Perms` and `Extensions` in the catalog, `SigFlags`, `XFA` and
/// `NeedAppearances` in the form, and a catalog that refers to the form.
fn signed_table(version: Version) -> XRefTable {
    let mut x = XRefTable::new(Config::default());
    x.header_version = Some(version);
    x.form = Some(dict(&[
        ("Fields", refs(&[10])),
        ("SigFlags", Object::Integer(3)),
        ("XFA", Object::Array(Vec::new())),
        ("NeedAppearances", Object::Bool(true)),
    ]));
    x.root_dict = Some(dict(&[
        ("Perms", Object::Dict(Dict::default())),
        ("Extensions", Object::Dict(Dict::default())),
        ("AcroForm", Object::Ref(r(4))),
    ]));
    x.signature_exist = true;
    x
}

/// `RemoveSignature`.
#[test]
fn remove_signature_strips_the_signature_state() {
    for (version, need_appearances) in [(Version::V17, true), (Version::V20, false)] {
        let mut x = signed_table(version);
        x.remove_signature();

        let root = x.catalog().unwrap();
        assert!(root.find(b"Perms").is_none());
        assert!(root.find(b"Extensions").is_none());
        let form = root.dict_entry(b"AcroForm").unwrap();
        assert!(form.find(b"SigFlags").is_none());
        assert!(form.find(b"XFA").is_none());
        assert!(form.find(b"Fields").is_some());
        assert_eq!(form.find(b"NeedAppearances").is_some(), need_appearances);

        let form = x.form.as_ref().unwrap();
        assert!(form.find(b"SigFlags").is_none());
        assert_eq!(form.find(b"NeedAppearances").is_some(), need_appearances);
    }
}

/// `RemoveSignature` changes nothing unless the document is signed or append-only.
#[test]
fn remove_signature_needs_a_signature() {
    let mut x = signed_table(Version::V17);
    x.signature_exist = false;
    x.remove_signature();
    assert!(x.catalog().unwrap().find(b"Perms").is_some());
    assert!(x.form.as_ref().unwrap().find(b"SigFlags").is_some());

    x.append_only = true;
    x.remove_signature();
    assert!(x.catalog().unwrap().find(b"Perms").is_none());
    assert!(x.form.as_ref().unwrap().find(b"SigFlags").is_none());
}

/// An indirect `AcroForm` becomes the direct form, in the catalog object of the table.
#[test]
fn remove_signature_writes_through_an_indirect_form() {
    let mut x = signed_table(Version::V17);
    let root = x.root_dict.take().unwrap();
    put(&mut x, 3, root);
    x.root = Some(r(3));
    let form = x.form.clone().unwrap();
    put(&mut x, 4, form);

    x.remove_signature();

    assert!(x.root_dict.is_none());
    let root = x.catalog().unwrap();
    assert!(root.find(b"Perms").is_none());
    let form = root.dict_entry(b"AcroForm").unwrap();
    assert!(form.find(b"SigFlags").is_none());
    assert!(form.find(b"Fields").is_some());
}

/// `dropFormRights` drops `Perms` and `XFA` of a form that is not signed.
#[test]
fn drop_form_rights_drops_perms_and_xfa() {
    let mut x = signed_table(Version::V17);
    x.signature_exist = false;
    let mut ctx = context(x);
    drop_form_rights(&mut ctx);

    let root = ctx.xref.catalog().unwrap();
    assert!(root.find(b"Perms").is_none());
    assert!(root.find(b"Extensions").is_some());
    let form = root.dict_entry(b"AcroForm").unwrap();
    assert!(form.find(b"XFA").is_none());
    assert!(form.find(b"SigFlags").is_some());
    assert!(ctx.xref.form.as_ref().unwrap().find(b"XFA").is_none());

    // No form: only `Perms` goes.
    let mut x = XRefTable::new(Config::default());
    x.root_dict = Some(dict(&[("Perms", Object::Dict(Dict::default()))]));
    let mut ctx = context(x);
    drop_form_rights(&mut ctx);
    let root = ctx.xref.catalog().unwrap();
    assert!(root.find(b"Perms").is_none());
    assert!(root.find(b"AcroForm").is_none());
}

/// `TestFillFormDropsXFAAndPerms`: a sample form with an `XFA` and a `Perms` that are written
/// out, unless the rights are dropped first.
#[test]
fn dropped_rights_are_not_written() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/samples/form/demoSinglePage/english.pdf"
    );
    let data = std::fs::read(path).unwrap();
    let cfg = Config {
        cmd: Cmd::FillFormFields,
        ..Config::default()
    };
    let cancel = AtomicBool::new(false);

    for drop_rights in [false, true] {
        let mut ctx = api::read_validate_and_optimize(&data, &cfg, &cancel).unwrap();
        // An empty XFA stream: validation refuses an empty XFA array.
        let mut xfa = ctx
            .xref
            .new_stream_dict_for_buf(Bytes::new(Vec::new(), 0, None));
        xfa.content = None;
        xfa.encode(ctx.xref.mem(), &cancel).unwrap();
        let xfa = Object::Stream(Box::new(xfa));
        let xfa = ctx.xref.insert_object(xfa).unwrap();
        let form = ctx.xref.form.as_mut().unwrap();
        assert!(
            form.find(b"SigFlags").is_none(),
            "the sample must be unsigned"
        );
        form.set(b"XFA", Object::Ref(r(xfa)));
        let form = form.clone();
        let perms = dict(&[("UR3", Object::Dict(dict(&[("Type", Object::name("Sig"))])))]);
        let root = ctx.xref.catalog_mut().unwrap();
        root.set(b"AcroForm", Object::Dict(form));
        root.set(b"Perms", Object::Dict(perms));
        if drop_rights {
            ctx.xref.remove_signature();
            drop_form_rights(&mut ctx);
        }
        fill_form(&mut ctx, &Form::default(), &WriteEnv::parity(), &cancel).unwrap();
        api::validate_context(&mut ctx, &cancel).unwrap();

        let out = api::write_context(&mut ctx, &WriteEnv::parity(), &cancel).unwrap();
        let mut back = api::read_validate_and_optimize(&out, &cfg, &cancel).unwrap();
        let has_perms = back.xref.catalog().unwrap().find(b"Perms").is_some();
        let has_xfa = back.xref.form.as_ref().unwrap().find(b"XFA").is_some();
        assert_eq!(has_perms, !drop_rights);
        assert_eq!(has_xfa, !drop_rights);
    }
}

fn rect(w: i64, h: i64) -> Object {
    Object::Array([0, 0, w, h].map(Object::Integer).to_vec())
}

/// A document with a text field (object 10, with the entries `extra`), a 100 x 20 widget of the
/// first page, and the form font `Helv` (object 40).
fn text_table(extra: &[(&str, Object)]) -> XRefTable {
    let mut x = table(&[10], &[&[10]]);
    x.table.insert(0, Entry::free_head());
    x.size = Some(41);
    x.header_version = Some(Version::V17);
    let font = dict(&[
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type1")),
        ("BaseFont", Object::name("Helvetica")),
        ("Encoding", Object::name("WinAnsiEncoding")),
    ]);
    put(&mut x, 40, font);
    let fonts = dict(&[("Helv", Object::Ref(r(40)))]);
    let resources = dict(&[("Font", Object::Dict(fonts))]);
    let form = x.form.as_mut().unwrap();
    form.set(b"DA", Object::string("/Helv 0 Tf 0 g"));
    form.set(b"DR", Object::Dict(resources));
    let mut field = widget("Tx", "t", &[("Rect", rect(100, 20))]);
    for (k, v) in extra {
        field.set(k.as_bytes(), v.clone());
    }
    put(&mut x, 10, field);
    set_widgets(&mut x, 1, &[10]);
    x
}

/// The form that sets the text field 10 to `value`.
fn text(value: &str) -> Form {
    let field = TextField {
        id: "10".to_string(),
        value: value.to_string(),
        ..TextField::default()
    };
    Form {
        text_fields: vec![field],
        ..Form::default()
    }
}

/// The form that sets the date field 10 to `value`.
fn date(value: &str) -> Form {
    let field = DateField {
        id: "10".to_string(),
        value: value.to_string(),
        ..DateField::default()
    };
    Form {
        date_fields: vec![field],
        ..Form::default()
    }
}

/// The normal appearance of the widget `num`: its reference, content and `Helv` or `F0` font.
fn appearance(x: &mut XRefTable, num: i64) -> (Ref, String, Ref) {
    let d = x.dereference_dict_ref(r(num)).unwrap().unwrap();
    let ap = d.dict_entry(b"AP").unwrap();
    let n = ap.indirect_ref_entry(b"N").unwrap();
    let sd = x.dereference_stream_dict(&Object::Ref(n)).unwrap().0;
    let sd = sd.unwrap();
    let resources = sd.dict.dict_entry(b"Resources").unwrap();
    let fonts = resources.dict_entry(b"Font").unwrap();
    let font = fonts
        .indirect_ref_entry(b"F0")
        .or_else(|| fonts.indirect_ref_entry(b"Helv"));
    let content = String::from_utf8_lossy(&sd.content.unwrap()).into_owned();
    (n, content, font.unwrap())
}

/// The content of the appearance of a 100 x 20 widget that shows `s` in Helvetica.
fn shown(s: &str) -> String {
    format!(
        "/Tx BMC q 1 1 98.0 18.0 re W n BT /Helv 12 Tf 0.00 0.00 0.00 RG 0.00 0.00 0.00 rg \
         2.00 5.76 Td ({s}) Tj ET Q EMC "
    )
}

/// A new appearance, then a new content for the same form XObject.
#[test]
fn fill_text_field() {
    let mut ctx = context(text_table(&[]));
    assert_eq!(fill(&mut ctx, &text("Hi")), Ok(true));
    let (n, content, font) = appearance(&mut ctx.xref, 10);
    assert_eq!((content, font), (shown("Hi"), r(40)));

    assert_eq!(fill(&mut ctx, &text("Hi")), Ok(false));
    assert_eq!(fill(&mut ctx, &text("Ho")), Ok(true));
    assert_eq!(appearance(&mut ctx.xref, 10), (n, shown("Ho"), r(40)));
}

/// A date field; the refresh of its appearance.
#[test]
fn fill_date_field() {
    let dv = ("DV", Object::string("2026-01-02"));
    let mut ctx = context(text_table(&[dv]));
    assert_eq!(fill(&mut ctx, &date("2026-12-31")), Ok(true));
    let (n, content, _) = appearance(&mut ctx.xref, 10);
    assert_eq!(content, shown("2026-12-31"));

    assert_eq!(fill(&mut ctx, &date("2027-01-01")), Ok(true));
    assert_eq!(
        appearance(&mut ctx.xref, 10),
        (n, shown("2027-01-01"), r(40))
    );
}

/// Comb cells, wrapped lines, and the background and border of `MK` and `Border`.
#[test]
fn fill_comb_multiline_and_border() {
    let extra = [
        ("Ff", Object::Integer(flags::COMB)),
        ("MaxLen", Object::Integer(4)),
    ];
    let mut ctx = context(text_table(&extra));
    assert_eq!(fill(&mut ctx, &text("ab")), Ok(true));
    let (_, content, _) = appearance(&mut ctx.xref, 10);
    assert!(
        content.contains("rg 0.50 5.76 Td (a) Tj 25.00 0.00 Td (b) Tj ET "),
        "{content}"
    );

    let mut ctx = context(text_table(&[("Ff", Object::Integer(flags::MULTILINE))]));
    assert_eq!(fill(&mut ctx, &text("a\nb")), Ok(true));
    let (_, content, _) = appearance(&mut ctx.xref, 10);
    assert!(
        content.contains("rg 2.00 6.13 Td (a) Tj ET BT 2.00 -7.74 Td (b) Tj ET Q "),
        "{content}"
    );

    let colour = |v: [i64; 3]| Object::Array(v.map(Object::Integer).to_vec());
    let mk = dict(&[("BG", colour([1, 0, 0])), ("BC", colour([0, 0, 1]))]);
    let extra = [("MK", Object::Dict(mk)), ("Border", colour([0, 0, 2]))];
    let mut ctx = context(text_table(&extra));
    assert_eq!(fill(&mut ctx, &text("a")), Ok(true));
    let (_, content, _) = appearance(&mut ctx.xref, 10);
    let start = "q 1.00 0.00 0.00 rg 0 0 100.00 20.00 re f \
                 0.00 0.00 1.00 RG 2.00 w 1.00 1.00 98.00 18.00 re s Q /Tx BMC ";
    let end = "EMC q 0.00 0.00 1.00 RG 1.00 w 1.00 1.00 98.00 18.00 re s Q ";
    assert!(
        content.starts_with(start) && content.ends_with(end),
        "{content}"
    );
}

/// Each kid of a field gets its own appearance, not the field.
#[test]
fn fill_text_field_kids() {
    let mut x = text_table(&[("Kids", refs(&[21]))]);
    let kid = dict(&[
        ("Subtype", Object::name("Widget")),
        ("Parent", Object::Ref(r(10))),
        ("Rect", rect(50, 20)),
    ]);
    put(&mut x, 21, kid);
    set_widgets(&mut x, 1, &[21]);
    let mut ctx = context(x);

    assert_eq!(fill(&mut ctx, &text("Hi")), Ok(true));
    let (_, content, _) = appearance(&mut ctx.xref, 21);
    assert!(content.contains("1 1 48.0 18.0 re W n "), "{content}");
    let field = ctx.xref.dereference_dict_ref(r(10)).unwrap().unwrap();
    assert!(field.find(b"AP").is_none());
}

/// `ensureUTF8FormFont`: a value that a core font cannot show is shown in the Roboto subset
/// that optimization found.
#[test]
fn fill_text_field_with_the_cached_roboto() {
    let mut x = text_table(&[]);
    let cancel = AtomicBool::new(false);
    let random = WriteEnv::parity().random;
    let roboto = crate::font::dict::type0_font_dict(&mut x, "Roboto-Regular", random, &cancel);
    let roboto = roboto.unwrap();
    let mut ctx = context(x);
    ctx.optimize = Some(RedundantObjs {
        roboto_font_obj: Some(roboto.num),
        ..RedundantObjs::default()
    });

    assert_eq!(fill(&mut ctx, &text("\u{3a9}")), Ok(true));
    let (_, content, font) = appearance(&mut ctx.xref, 10);
    assert!(content.contains("/F0 12 Tf "), "{content}");
    assert_eq!(font, roboto);
}

/// `TestChildWidgetHelpersAddKidDereferenceContext` and
/// `TestRootFillAppearanceErrorsIncludePhase`, for text and date fields.
#[test]
fn fill_text_and_date_errors_name_their_phase() {
    let mut bad_rect = rect(10, 10);
    if let Object::Array(a) = &mut bad_rect {
        a[0] = Object::string("invalid");
    }
    let kids = ("Kids", Object::Array(vec![Object::Integer(1)]));
    let cases = [
        (kids, "kid 1: dereference"),
        (("Rect", bad_rect), "appearance:"),
    ];
    for (entry, what) in cases {
        let dv = ("DV", Object::string("2026-01-02"));
        let dated = (vec![entry.clone(), dv], date("2026-12-31"));
        for (extra, form) in [(vec![entry], text("new")), dated] {
            let mut ctx = context(text_table(&extra));
            let e = fill(&mut ctx, &form).unwrap_err().to_string();
            assert_eq!(e.matches(what).count(), 1, "{e}");
        }
    }
}

fn strings(a: &[&str]) -> Object {
    Object::Array(a.iter().map(Object::string).collect())
}

/// The choice field 10 of `text_table` with the flags `ff`, the options `opts` and `extra`.
fn choice_table(ff: i64, opts: &[&str], extra: &[(&str, Object)]) -> XRefTable {
    let mut entries = vec![
        ("FT", Object::name("Ch")),
        ("Ff", Object::Integer(ff)),
        ("Opt", strings(opts)),
    ];
    entries.extend_from_slice(extra);
    text_table(&entries)
}

fn combo(value: &str, locked: bool) -> Form {
    let field = ComboBox {
        id: "10".to_string(),
        value: value.to_string(),
        locked,
        ..ComboBox::default()
    };
    Form {
        combo_boxes: vec![field],
        ..Form::default()
    }
}

fn list(values: &[&str]) -> Form {
    let field = ListBox {
        id: "10".to_string(),
        values: values.iter().map(ToString::to_string).collect(),
        ..ListBox::default()
    };
    Form {
        list_boxes: vec![field],
        ..Form::default()
    }
}

/// Whether the object 10 has the entry `key`.
fn has(x: &mut XRefTable, key: &[u8]) -> bool {
    let d = x.dereference_dict_ref(r(10)).unwrap().unwrap();
    d.find(key).is_some()
}

/// The `I` of the object 10.
fn indices(x: &mut XRefTable) -> Vec<i64> {
    let d = x.dereference_dict_ref(r(10)).unwrap().unwrap();
    let a = d.array_entry(b"I").unwrap();
    a.iter()
        .map(|o| match o {
            Object::Integer(i) => *i,
            other => panic!("{other:?}"),
        })
        .collect()
}

/// The border of a choice widget without one.
const NO_BORDER: &str = "q 0.00 0.00 0.00 RG 0.00 w 0.00 0.00 100.00 20.00 re s Q ";

/// A combo box: a new value alone makes no appearance, locking makes it, unlocking removes it,
/// and a value that is no option removes `V` and `I`.
#[test]
fn fill_combo_box() {
    let mut ctx = context(choice_table(flags::COMBO, &["a", "b"], &[]));
    assert_eq!(fill(&mut ctx, &combo("b", false)), Ok(true));
    assert_eq!(indices(&mut ctx.xref), [1]);
    assert!(!has(&mut ctx.xref, b"AP"));

    assert_eq!(fill(&mut ctx, &combo("b", true)), Ok(true));
    let (_, content, font) = appearance(&mut ctx.xref, 10);
    let want = format!(
        "{NO_BORDER}/Tx BMC q 1 1 98.00 18.00 re W n BT /Helv 12 Tf 0.00 0.00 0.00 RG \
         0.00 0.00 0.00 rg 2.00 5.76 Td (b) Tj ET Q EMC "
    );
    assert_eq!((content, font), (want, r(40)));

    assert_eq!(fill(&mut ctx, &combo("z", false)), Ok(true));
    for key in [b"AP".as_slice(), b"I", b"V"] {
        assert!(!has(&mut ctx.xref, key));
    }
}

/// A multiple selection list box: the selected options are highlighted below the text.
#[test]
fn fill_list_box() {
    let mut ctx = context(choice_table(flags::MULTISELECT, &["a", "b", "c"], &[]));
    assert_eq!(fill(&mut ctx, &list(&["a", "c"])), Ok(true));
    assert_eq!(indices(&mut ctx.xref), [0, 2]);
    let (n, content, _) = appearance(&mut ctx.xref, 10);
    let want = format!(
        "{NO_BORDER}/Tx BMC q 1 1 98.00 18.00 re W n \
         0.60 0.76 0.85 rg 1 6.13 98.00 13.87 re f \
         0.60 0.76 0.85 rg 1 -21.62 98.00 13.87 re f \
         BT /Helv 12 Tf 0.00 0.00 0.00 RG 0.00 0.00 0.00 rg 2.00 8.83 Td (a) Tj ET \
         BT 2.00 -5.04 Td (b) Tj ET BT 2.00 -18.92 Td (c) Tj ET Q EMC {NO_BORDER}"
    );
    assert_eq!(content, want);

    assert_eq!(fill(&mut ctx, &list(&["a", "c"])), Ok(false));
    assert_eq!(fill(&mut ctx, &list(&["b"])), Ok(true));
    let (m, content, _) = appearance(&mut ctx.xref, 10);
    assert_eq!((m, content.matches(" re f ").count()), (n, 1));
}

/// `TestFillFormClearsSingleSelectListBox`.
#[test]
fn fill_clears_single_select_list_box() {
    let selected = Object::Array(vec![Object::Integer(0)]);
    let extra = [("I", selected), ("V", Object::string("a"))];
    let mut ctx = context(choice_table(0, &["a", "b"], &extra));
    assert_eq!(fill(&mut ctx, &list(&[])), Ok(true));
    for key in [b"I".as_slice(), b"V"] {
        assert!(!has(&mut ctx.xref, key));
    }
}

/// Each kid gets an appearance, one that is a reference and a direct one in an indirect `Kids`.
#[test]
fn fill_list_box_kids() {
    let kid = dict(&[
        ("Subtype", Object::name("Widget")),
        ("Parent", Object::Ref(r(10))),
        ("Rect", rect(50, 20)),
    ]);
    let mut x = choice_table(0, &["a"], &[("Kids", Object::Ref(r(22)))]);
    put(&mut x, 21, kid.clone());
    let kids = vec![Object::Ref(r(21)), Object::Dict(kid)];
    x.table.insert(22, Entry::gen0(Object::Array(kids)));
    x.size = Some(41);
    set_widgets(&mut x, 1, &[21]);
    let mut ctx = context(x);

    assert_eq!(fill(&mut ctx, &list(&["a"])), Ok(true));
    let (_, content, _) = appearance(&mut ctx.xref, 21);
    assert!(content.contains("1 1 48.00 18.00 re W n "), "{content}");
    let array = Object::Ref(r(22));
    let kids = ctx.xref.dereference_array(&array).unwrap();
    let Some(Object::Dict(direct)) = kids.and_then(|a| a.get(1).cloned()) else {
        panic!("no direct kid");
    };
    assert!(direct.find(b"AP").is_some());
}

/// `TestRootFillAppearanceErrorsIncludePhase`, for combo and list boxes.
#[test]
fn fill_choice_errors_name_their_phase() {
    let mut bad_rect = rect(10, 10);
    if let Object::Array(a) = &mut bad_rect {
        a[0] = Object::string("invalid");
    }
    for (ff, form) in [(flags::COMBO, combo("a", true)), (0, list(&["a"]))] {
        let extra = [("Rect", bad_rect.clone())];
        let mut ctx = context(choice_table(ff, &["a"], &extra));
        let e = fill(&mut ctx, &form).unwrap_err().to_string();
        assert_eq!(e.matches("appearance:").count(), 1, "{e}");
    }
}

/// `TestChoiceSelectionIndices`: blank options keep their positions.
#[test]
fn choice_selection_indices() {
    let opt = strings(&["", "a", "", "b"]);
    let cancel = AtomicBool::new(false);
    let cases: [(bool, &[&str], &[usize]); 4] = [
        (false, &[""], &[0]),
        (false, &["b"], &[3]),
        (true, &["a", "b"], &[1, 3]),
        (false, &[], &[]),
    ];
    for (multi, values, want) in cases {
        let mut x = XRefTable::new(Config::default());
        let mut d = dict(&[("Opt", opt.clone())]);
        let cx = Cx::new(x.mem(), &cancel);
        let opts = parse_choice_options(&mut x, &cx, &d).unwrap();
        let values: Vec<String> = values.iter().map(ToString::to_string).collect();
        let ind = update_list_box_values(&cx, multi, &mut d, &opts, &values).unwrap();
        assert_eq!(ind, want, "{values:?}");
    }
}

/// The kids of a button field share one dictionary of appearance states (their number times its
/// size is the work): the cancel flag stops the fill between two kids.
#[test]
fn fill_of_many_kids_stops_at_the_cancel_flag() {
    const N: i64 = 10_000;
    let states: Vec<String> = (0..N).map(|i| format!("s{i}")).collect();
    let states: Vec<&str> = states.iter().map(String::as_str).collect();
    let Object::Dict(shared) = ap(&states) else {
        panic!("no appearance dictionary");
    };
    let kids: Vec<i64> = (100..100 + N).collect();
    for (ff, form) in [
        (
            flags::RADIO,
            Form {
                radio_button_groups: vec![radio("20", "none")],
                ..Form::default()
            },
        ),
        (
            0,
            Form {
                check_boxes: vec![check_box("20", true, false)],
                ..Form::default()
            },
        ),
    ] {
        let mut x = table(&[20], &[&[100]]);
        let field = dict(&[
            ("FT", Object::name("Btn")),
            ("T", Object::string("rg")),
            ("Ff", Object::Integer(ff)),
            ("Kids", refs(&kids)),
        ]);
        put(&mut x, 20, field);
        put(&mut x, 21, shared.dict_entry(b"N").unwrap().clone());
        for &num in &kids {
            let kid = dict(&[
                ("Parent", Object::Ref(r(20))),
                ("AS", Object::name("Off")),
                ("AP", Object::Dict(dict(&[("N", Object::Ref(r(21)))]))),
            ]);
            put(&mut x, num, kid);
        }
        set_widgets(&mut x, 1, &[100]);
        let mut ctx = context(x);

        let cancel = Arc::new(AtomicBool::new(false));
        let (done, wait) = std::sync::mpsc::channel();
        let flag = cancel.clone();
        std::thread::spawn(move || {
            let result = fill_form(&mut ctx, &form, &WriteEnv::parity(), &flag);
            done.send(result.map_err(|e| e.root().clone())).ok()
        });
        std::thread::sleep(Duration::from_millis(50));
        cancel.store(true, Ordering::Relaxed);
        let result = wait.recv_timeout(Duration::from_secs(2));
        assert_eq!(result, Ok(Err(Error::Cancelled)), "Ff {ff}");
    }
}

/// A state name that is not UTF-8 is chosen by the text that the export gives for it.
#[test]
fn a_state_that_is_not_utf8_is_chosen_by_its_exported_text() {
    let mut x = XRefTable::new(Config::default());
    let cancel = AtomicBool::new(false);
    let cx = Cx::new(x.mem(), &cancel);
    let kid = |state: &[u8]| {
        let mut n = Dict::default();
        n.set(state, Object::Integer(1));
        let ap = dict(&[("N", Object::Dict(n))]);
        Object::Dict(dict(&[("AP", Object::Dict(ap))]))
    };
    let kids = Object::Array(vec![kid(b"Frau"), kid(b"M\xe4nnlich")]);
    let mut field = dict(&[("V", Object::name("Frau")), ("Kids", kids)]);
    let form = Form {
        radio_button_groups: vec![radio("1", "M\u{fffd}nnlich")],
        ..Form::default()
    };
    let mut ok = false;
    fill_radio_button_group(
        &mut x,
        &cx,
        &form,
        &mut field,
        "1",
        "1",
        &[],
        false,
        &mut ok,
    )
    .unwrap();
    assert_eq!(field.name_entry(b"V"), Some(b"M\xe4nnlich".as_slice()));
    let selected: Vec<_> = (0..2)
        .map(|i| match &field.array_entry(b"Kids").unwrap()[i] {
            Object::Dict(kid) => kid.name_entry(b"AS").unwrap().to_vec(),
            _ => panic!("kid {i}"),
        })
        .collect();
    assert_eq!(selected, [b"Off".to_vec(), b"M\xe4nnlich".to_vec()]);
}
