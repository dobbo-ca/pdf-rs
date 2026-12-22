//! Ports of the button tests of Go's form package (fill_test.go: the radio button, lookup and
//! error context cases; fill_checkbox_test.go; ghsa_gx4m_7r76_vpww_test.go) and of
//! api/test/form_rights_test.go, and the tests of `CalcCheckBoxASNames`, `RemoveSignature` and
//! `dropFormRights`.
//!
//! The in-memory documents are tables as in `tests.rs`. The widgets of the pages that validation
//! records are set by hand.

use super::fill::{
    FieldType, calc_check_box_as_names, fill_check_box, fill_radio_button_group, fill_radio_buttons,
};
use super::tests::{ap, dict, put, r, refs, table, widget};
use super::*;
use crate::annotation::{Annot, AnnotationType, PgAnnots};
use crate::api;
use crate::config::{Cmd, Config};
use crate::env::WriteEnv;
use crate::error::Error;
use crate::ledger::Bytes;
use crate::model::{Context, Version, XRefTable};
use crate::object::string::encode_name;
use crate::object::{Dict, Object};
use std::sync::atomic::AtomicBool;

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
    let kid = dict(&[("AS", Object::name("Off")), ("AP", ap(&["Off", "Checked"]))]);
    put(&mut x, 1, kid);
    let mut field = dict(&[("V", Object::name("Off")), ("Kids", refs(&[1]))]);

    for (value, want) in [(true, "Checked"), (false, "Off")] {
        let form = Form {
            check_boxes: vec![check_box("agree", value, false)],
            ..Form::default()
        };
        let mut ok = false;
        fill_check_box(&mut x, &form, &mut field, "agree", "agree", false, &mut ok).unwrap();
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
        fill_radio_button_group(&mut x, &form, &mut field, "1", "1", &opts, false, &mut ok)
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
        let mut d = dict(&[("Kids", Object::Array(vec![valid.clone(), kid]))]);
        let e = fill_radio_buttons(&mut x, &mut d, b"Yes").unwrap_err();
        assert!(e.to_string().contains(want), "{want}: {e}");
    }
}

/// `TestChildWidgetHelpersAddKidDereferenceContext` (the check box case): the kid is named once.
#[test]
fn check_box_kid_dereference_context() {
    let mut x = XRefTable::new(Config::default());
    let kids = Object::Array(vec![Object::Integer(1)]);
    let mut d = dict(&[("V", Object::name("Off")), ("Kids", kids)]);
    let form = Form {
        check_boxes: vec![check_box("7", true, false)],
        ..Form::default()
    };
    let e = fill_check_box(&mut x, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
    assert!(e.to_string().contains("kid 1: dereference"), "{e}");
    assert_eq!(e.to_string().matches("kid 1").count(), 1, "{e}");
}

/// `TestRootFillAppearanceErrorsIncludePhase` and the check box case of
/// `TestFormNameEntriesRejectWrongTypesWithoutPanic`: the `appearance` and `checkbox` contexts.
#[test]
fn check_box_error_contexts() {
    let mut x = XRefTable::new(Config::default());
    let form = Form {
        check_boxes: vec![check_box("7", true, false)],
        ..Form::default()
    };
    let mut d = dict(&[("V", Object::name("Off")), ("AS", Object::name("Off"))]);
    let e = fill_check_box(&mut x, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
    assert_eq!(e.to_string().matches("appearance:").count(), 1, "{e}");

    let mut d = dict(&[("V", Object::Integer(1))]);
    let e = fill_check_box(&mut x, &form, &mut d, "7", "field", false, &mut false).unwrap_err();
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

/// A pushbutton has no value, and a text field that the form has an entry for is not supported.
#[test]
fn fill_skips_pushbuttons_and_refuses_text() {
    let mut x = table(&[30, 31], &[&[30, 31]]);
    let push = widget("Btn", "p", &[("Ff", Object::Integer(flags::PUSHBUTTON))]);
    put(&mut x, 30, push);
    put(&mut x, 31, widget("Tx", "t", &[("V", Object::string("x"))]));
    set_widgets(&mut x, 1, &[30, 31]);
    let mut ctx = context(x);

    let entry = check_box("30", true, false);
    let form = Form {
        check_boxes: vec![entry],
        ..Form::default()
    };
    assert_eq!(fill(&mut ctx, &form), Ok(false));

    let text = TextField {
        id: "31".to_string(),
        value: "y".to_string(),
        ..TextField::default()
    };
    let form = Form {
        text_fields: vec![text],
        ..Form::default()
    };
    let e = fill(&mut ctx, &form).unwrap_err();
    assert_eq!(e.class(), "unsupported-resource", "{e}");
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
