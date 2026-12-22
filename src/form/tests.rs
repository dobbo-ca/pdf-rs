//! Ports of the export tests of Go's form package (export_annots_test.go, button_kind_test.go,
//! form_test.go) and of `TestExportForm` (api/test/form_test.go:179-183).
//!
//! The Go tests build their documents in memory; so do these, as tables with a page tree and a
//! form, so that a test needs no file.

use super::export::{
    export_btn, extract_radio_button_group, extract_radio_button_group_options, fields_for_annots,
    locate_apn,
};
use super::field::{
    Cx, fully_qualified_field_name, fully_qualified_field_name_depth, get_dv, get_v,
    inherited_field_flags, inherited_field_type, is_field,
};
use super::*;
use crate::api;
use crate::config::{Cmd, Config};
use crate::env::WriteEnv;
use crate::error::{Error, Sentinel};
use crate::model::XRefTable;
use crate::model::xref::Entry;
use crate::object::{Dict, Object, Ref};
use crate::validate::form::FormFieldVisit;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn r(num: i64) -> Ref {
    Ref { num, generation: 0 }
}

pub(super) fn dict(entries: &[(&str, Object)]) -> Dict {
    let mut d = Dict::default();
    for (k, v) in entries {
        d.set(k.as_bytes(), v.clone());
    }
    d
}

pub(super) fn refs(nums: &[i64]) -> Object {
    Object::Array(nums.iter().map(|n| Object::Ref(r(*n))).collect())
}

/// An appearance dictionary with the normal appearance states `states`.
pub(super) fn ap(states: &[&str]) -> Object {
    let n: Vec<(&str, Object)> = states.iter().map(|s| (*s, Object::Integer(0))).collect();
    Object::Dict(dict(&[("N", Object::Dict(dict(&n)))]))
}

pub(super) fn put(x: &mut XRefTable, num: i64, d: Dict) {
    x.table.insert(num, Entry::gen0(Object::Dict(d)));
}

/// A table with a form of the fields `fields` and one page (object 1, kid of the root, object 2)
/// per entry of `pages`, each the widgets that it shows (objects 2, 3, ... are the pages).
/// The other objects are added by the caller.
pub(super) fn table(fields: &[i64], pages: &[&[i64]]) -> XRefTable {
    let mut x = XRefTable::new(Config::default());
    x.root_dict = Some(dict(&[("Pages", Object::Ref(r(1)))]));
    x.form = Some(dict(&[("Fields", refs(fields))]));
    let kids: Vec<i64> = (2..2 + pages.len() as i64).collect();
    put(
        &mut x,
        1,
        dict(&[
            ("Type", Object::name("Pages")),
            ("Count", Object::Integer(pages.len() as i64)),
            ("Kids", refs(&kids)),
        ]),
    );
    for (i, widgets) in pages.iter().enumerate() {
        put(
            &mut x,
            2 + i as i64,
            dict(&[("Type", Object::name("Page")), ("Annots", refs(widgets))]),
        );
    }
    x.page_count = pages.len() as i64;
    x
}

fn export(x: &mut XRefTable) -> Result<(FormGroup, bool), Error> {
    let cancel = AtomicBool::new(false);
    export_form(x, "dir/doc.pdf", &WriteEnv::parity(), &cancel)
}

pub(super) fn widget(ft: &str, name: &str, extra: &[(&str, Object)]) -> Dict {
    let mut d = dict(&[
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name("Widget")),
        ("FT", Object::name(ft)),
        ("T", Object::string(name)),
    ]);
    for (k, v) in extra {
        d.set(k.as_bytes(), v.clone());
    }
    d
}

fn with_cx<T>(x: &mut XRefTable, f: impl FnOnce(&mut XRefTable, &mut Cx<'_>) -> T) -> T {
    let cancel = AtomicBool::new(false);
    let mut cx = Cx::new(x.mem(), &cancel);
    f(x, &mut cx)
}

/// `TestExportFormFollowsAnnotationOrder` (export_annots_test.go:55): fields come in the order of
/// the page's widgets, a field once.
#[test]
fn annotation_order_is_kept() {
    let mut x = table(&[10, 11, 12], &[&[12, 10, 11, 10]]);
    for (n, name) in [(10, "a"), (11, "b"), (12, "c")] {
        put(
            &mut x,
            n,
            widget("Tx", name, &[("V", Object::string(name))]),
        );
    }
    let (g, ok) = export(&mut x).unwrap();
    assert!(ok);
    let names: Vec<&str> = g.forms[0]
        .text_fields
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(names, ["c", "a", "b"]);
    assert_eq!(g.forms[0].text_fields[0].pages, [1]);
}

/// A direct (non-widget) annotation is skipped.
#[test]
fn direct_annotations_are_skipped() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, widget("Tx", "a", &[]));
    let annots = vec![
        Object::Dict(dict(&[("Subtype", Object::name("Link"))])),
        Object::Ref(r(10)),
    ];
    let fields = vec![Object::Ref(r(10))];
    let found = with_cx(&mut x, |x, cx| {
        fields_for_annots(x, cx, &annots, &fields).unwrap()
    });
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "a");
}

/// `fieldsForAnnots` wants references.
#[test]
fn annotation_must_be_a_reference() {
    let mut x = table(&[10], &[&[10]]);
    let e = with_cx(&mut x, |x, cx| {
        fields_for_annots(x, cx, &[Object::Integer(1)], &[]).unwrap_err()
    });
    assert!(e.to_string().contains("expected indirect reference"), "{e}");
}

/// A field on two pages has both.
#[test]
fn field_on_two_pages() {
    let mut x = table(&[10], &[&[10], &[10]]);
    put(&mut x, 10, widget("Tx", "a", &[]));
    let (g, _) = export(&mut x).unwrap();
    assert_eq!(g.forms[0].text_fields.len(), 1);
    assert_eq!(g.forms[0].text_fields[0].pages, [1, 2]);
}

/// The header: base name of the source, this crate's version, the clock of the environment.
#[test]
fn header_fields() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, widget("Tx", "a", &[]));
    x.title = "T".to_string();
    let (g, _) = export(&mut x).unwrap();
    assert_eq!(g.header.source, "doc.pdf");
    assert_eq!(g.header.title, "T");
    assert!(g.header.version.starts_with("pdf-rs "));
    assert_eq!(g.header.creation, "2000-01-01 00:00:00 UTC");
}

/// `TestChoiceHierarchyOperations` (export_annots_test.go:205, the export part): the kind and
/// the options of a choice field come from the flags of its grandparent, whether the widget is
/// merged with the field or two kids of it; blank options are dropped.
#[test]
fn choice_hierarchy_export() {
    for ff in [0, flags::COMBO, flags::MULTISELECT] {
        for merged in [true, false] {
            let mut x = if merged {
                table(&[4], &[&[5]])
            } else {
                table(&[4], &[&[6, 7]])
            };
            let v = if ff == flags::MULTISELECT {
                Object::Array(vec![Object::string("a")])
            } else {
                Object::string("a")
            };
            put(
                &mut x,
                4,
                dict(&[
                    ("T", Object::string("group")),
                    ("FT", Object::name("Ch")),
                    ("Ff", Object::Integer(ff)),
                    ("Kids", refs(&[5])),
                ]),
            );
            let opt = ["", "a", "", "b"].map(Object::string).to_vec();
            let mut field = dict(&[
                ("T", Object::string("field")),
                ("Parent", Object::Ref(r(4))),
                ("Opt", Object::Array(opt)),
                ("V", v.clone()),
                ("DV", v),
            ]);
            if merged {
                field.set(b"Subtype", Object::name("Widget"));
            } else {
                field.set(b"Kids", refs(&[6, 7]));
                for n in [6, 7] {
                    let kid = [
                        ("Subtype", Object::name("Widget")),
                        ("Parent", Object::Ref(r(5))),
                    ];
                    put(&mut x, n, dict(&kid));
                }
            }
            put(&mut x, 5, field);
            let (g, ok) = export(&mut x).unwrap();
            assert!(ok, "ff {ff} merged {merged}");
            let f = &g.forms[0];
            if ff == flags::COMBO {
                assert_eq!(f.combo_boxes.len(), 1);
                assert_eq!(f.combo_boxes[0].options, ["a", "b"]);
                assert_eq!(f.combo_boxes[0].value, "a");
                assert_eq!(f.combo_boxes[0].name, "group.field");
                assert!(f.list_boxes.is_empty());
            } else {
                assert_eq!(f.list_boxes.len(), 1);
                assert_eq!(f.list_boxes[0].options, ["a", "b"]);
                assert_eq!(f.list_boxes[0].values, ["a"]);
                assert_eq!(f.list_boxes[0].name, "group.field");
                assert_eq!(f.list_boxes[0].multi, ff == flags::MULTISELECT);
                assert!(f.combo_boxes.is_empty());
            }
        }
    }
}

/// `TestTextHierarchyOperations` (export_annots_test.go:236): the name joins the parents' names,
/// V and DV are inherited, a multiline flag on the parent counts.
#[test]
fn text_hierarchy_multiline() {
    let mut x = table(&[10], &[&[11]]);
    put(
        &mut x,
        10,
        dict(&[
            ("T", Object::string("group")),
            ("FT", Object::name("Tx")),
            ("Ff", Object::Integer(flags::MULTILINE)),
            ("V", Object::string("old")),
            ("DV", Object::string("first\nsecond")),
            ("Kids", refs(&[11])),
        ]),
    );
    put(
        &mut x,
        11,
        dict(&[
            ("T", Object::string("field")),
            ("Subtype", Object::name("Widget")),
            ("Parent", Object::Ref(r(10))),
        ]),
    );
    let (g, _) = export(&mut x).unwrap();
    let t = &g.forms[0].text_fields[0];
    assert_eq!(t.name, "group.field");
    assert_eq!(t.value, "old");
    assert_eq!(t.default, "first\nsecond");
    assert!(t.multiline);
}

/// `TestButtonExportUsesRadioFlag` (button_kind_test.go:77): the radio flag decides between a
/// radio button group and a checkbox, also when the flag is inherited. A pushbutton is not
/// exported.
#[test]
fn button_kinds() {
    let mut x = table(&[10, 12, 13], &[&[10, 11, 12, 13]]);
    put(
        &mut x,
        10,
        widget(
            "Btn",
            "r",
            &[
                ("Ff", Object::Integer(flags::RADIO)),
                ("V", Object::name("a")),
            ],
        ),
    );
    put(
        &mut x,
        12,
        widget(
            "Btn",
            "c",
            &[("V", Object::name("Yes")), ("DV", Object::name("Off"))],
        ),
    );
    put(
        &mut x,
        13,
        widget("Btn", "p", &[("Ff", Object::Integer(flags::PUSHBUTTON))]),
    );
    put(&mut x, 11, dict(&[("Subtype", Object::name("Widget"))]));
    let (g, ok) = export(&mut x).unwrap();
    assert!(ok);
    let f = &g.forms[0];
    assert_eq!(f.radio_button_groups.len(), 1);
    assert_eq!(f.radio_button_groups[0].name, "r");
    assert_eq!(f.check_boxes.len(), 1);
    assert!(f.check_boxes[0].value);
    assert!(!f.check_boxes[0].default);
}

/// An inherited radio flag makes a radio button group.
#[test]
fn inherited_radio_flag() {
    let mut x = table(&[10], &[&[11]]);
    put(
        &mut x,
        10,
        dict(&[
            ("T", Object::string("g")),
            ("FT", Object::name("Btn")),
            ("Ff", Object::Integer(flags::RADIO)),
            ("Kids", refs(&[11])),
        ]),
    );
    put(
        &mut x,
        11,
        dict(&[
            ("Subtype", Object::name("Widget")),
            ("AP", ap(&["a", "Off"])),
            ("Parent", Object::Ref(r(10))),
        ]),
    );
    let (g, _) = export(&mut x).unwrap();
    assert_eq!(g.forms[0].radio_button_groups.len(), 1);
    assert!(g.forms[0].check_boxes.is_empty());
}

/// A pushbutton is skipped by `exportBtn`.
#[test]
fn export_btn_skips_pushbutton() {
    let mut x = table(&[10], &[&[10]]);
    let d = widget("Btn", "p", &[]);
    let mut form = Form::default();
    let mut ok = false;
    with_cx(&mut x, |x, cx| {
        export_btn(
            x,
            cx,
            1,
            &mut form,
            &d,
            "10",
            "p",
            "",
            false,
            &mut ok,
            Some(flags::PUSHBUTTON),
        )
        .unwrap();
    });
    assert!(!ok);
    assert_eq!(form, Form::default());
}

/// `inheritedFieldFlags` rejects a parent cycle.
#[test]
fn inherited_field_flags_rejects_cycle() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, dict(&[("Parent", Object::Ref(r(11)))]));
    put(&mut x, 11, dict(&[("Parent", Object::Ref(r(10)))]));
    let d = dict(&[("Parent", Object::Ref(r(10)))]);
    let e = inherited_field_flags(&mut x, &d).unwrap_err();
    assert!(e.is(Sentinel::FormFieldCycle), "{e}");
}

/// `inheritedFieldType` rejects a parent cycle.
#[test]
fn inherited_field_type_rejects_cycle() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, dict(&[("Parent", Object::Ref(r(11)))]));
    put(&mut x, 11, dict(&[("Parent", Object::Ref(r(10)))]));
    let d = dict(&[("Parent", Object::Ref(r(10)))]);
    let e = with_cx(&mut x, |x, cx| inherited_field_type(x, cx, &d).unwrap_err());
    assert!(e.is(Sentinel::FormFieldCycle), "{e}");
}

/// The fully qualified name walks a parent cycle once only.
#[test]
fn fully_qualified_name_rejects_cycle() {
    let mut x = table(&[12], &[&[10]]);
    put(&mut x, 10, dict(&[("Parent", Object::Ref(r(11)))]));
    put(&mut x, 11, dict(&[("Parent", Object::Ref(r(10)))]));
    let fields = vec![Object::Ref(r(12))];
    let e = with_cx(&mut x, |x, cx| {
        let (mut id, mut name) = (String::new(), String::new());
        fully_qualified_field_name(x, cx, r(10), &fields, &mut id, &mut name).unwrap_err()
    });
    assert!(e.is(Sentinel::FormFieldCycle), "{e}");
}

/// The fully qualified name stops at the recursion limit.
#[test]
fn fully_qualified_name_depth_limit() {
    let mut x = table(&[12], &[&[10]]);
    put(&mut x, 10, dict(&[("T", Object::string("a"))]));
    let fields = vec![Object::Ref(r(10))];
    let e = with_cx(&mut x, |x, cx| {
        let (mut id, mut name) = (String::new(), String::new());
        let mut visit = FormFieldVisit::default();
        fully_qualified_field_name_depth(
            x,
            cx,
            r(10),
            &fields,
            &mut id,
            &mut name,
            1 << 20,
            &mut visit,
        )
        .unwrap_err()
    });
    assert!(e.is(Sentinel::MaxRecursionDepth), "{e}");
}

/// `inheritedV` and `inheritedDV` reject a parent cycle, which overflows Go's stack.
#[test]
fn inherited_values_reject_cycle() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, dict(&[("Parent", Object::Ref(r(11)))]));
    put(&mut x, 11, dict(&[("Parent", Object::Ref(r(10)))]));
    let d = dict(&[("Parent", Object::Ref(r(10)))]);
    for get in [get_v, get_dv] {
        let e = with_cx(&mut x, |x, cx| get(x, cx, &d).unwrap_err());
        assert!(e.is(Sentinel::FormFieldCycle), "{e}");
    }
}

/// Every walk up a chain of more parents than the recursion limit stops at the limit.
#[test]
fn deep_parent_chains_hit_the_recursion_limit() {
    let mut x = table(&[100], &[&[220]]);
    put(&mut x, 100, dict(&[("T", Object::string("a"))]));
    for n in 101..=220 {
        put(&mut x, n, dict(&[("Parent", Object::Ref(r(n - 1)))]));
    }
    let d = dict(&[("Parent", Object::Ref(r(220)))]);
    let fields = [Object::Ref(r(100))];
    let errors = with_cx(&mut x, |x, cx| {
        let (mut id, mut name) = (String::new(), String::new());
        [
            fully_qualified_field_name(x, cx, r(220), &fields, &mut id, &mut name).map(drop),
            inherited_field_type(x, cx, &d).map(drop),
            inherited_field_flags(x, &d).map(drop),
            get_v(x, cx, &d).map(drop),
            get_dv(x, cx, &d).map(drop),
        ]
    });
    for e in errors {
        let e = e.unwrap_err();
        assert!(e.is(Sentinel::MaxRecursionDepth), "{e}");
    }
}

/// `TestFieldHierarchyResolution` (form_test.go:32): merged fields, separate widgets and a local
/// type that overrides the type of the ancestor.
#[test]
fn field_hierarchy_resolution() {
    // The case, the type of the root, the type of the field, the name of the root, the wanted
    // name, and whether the widget is merged with the field.
    let cases = [
        ("text widget", "Tx", "", "root", "root.field", false),
        ("button widget", "Btn", "", "root", "root.field", false),
        ("choice widget", "Ch", "", "root", "root.field", false),
        ("merged text", "Tx", "", "root", "root.field", true),
        ("local type", "Tx", "Ch", "root", "root.field", true),
        ("unnamed ancestor", "Tx", "", "", "field", true),
    ];
    for (case, ancestor, local, root_name, want_name, merged) in cases {
        let mut x = XRefTable::new(Config::default());
        let mut root = dict(&[("FT", Object::name(ancestor)), ("Kids", refs(&[2]))]);
        if !root_name.is_empty() {
            root.set(b"T", Object::string(root_name));
        }
        let mut field = dict(&[
            ("T", Object::string("field")),
            ("Parent", Object::Ref(r(1))),
        ]);
        let mut want_type = ancestor;
        if !local.is_empty() {
            field.set(b"FT", Object::name(local));
            want_type = local;
        }
        let mut widget_ref = r(2);
        if !merged {
            widget_ref = r(3);
            field.set(b"Kids", refs(&[3]));
            put(&mut x, 3, dict(&[("Parent", Object::Ref(r(2)))]));
        }
        put(&mut x, 1, root);
        put(&mut x, 2, field);
        let fields = [Object::Ref(r(1))];
        let fi = with_cx(&mut x, |x, c| is_field(x, c, widget_ref, &fields));
        let fi = fi.unwrap().unwrap();
        assert_eq!(fi.name, want_name, "{case}");
        assert_eq!(fi.id, "1.2", "{case}");
        assert_eq!(fi.ft.as_deref(), Some(want_type.as_bytes()), "{case}");
        if !merged {
            assert_eq!(fi.ind_ref, Some(r(2)), "{case}");
        }
    }
}

/// `locateAPN`: a state dictionary gives its states, a stream none.
#[test]
fn locate_apn_states() {
    let mut x = table(&[10], &[&[10]]);
    let states = dict(&[("On", Object::Integer(0)), ("Off", Object::Integer(0))]);
    let d = dict(&[("AP", Object::Dict(dict(&[("N", Object::Dict(states))])))]);
    let got = locate_apn(&mut x, &d).unwrap().unwrap();
    assert_eq!(got.len(), 2);
    assert!(got.find(b"On").is_some() && got.find(b"Off").is_some());
    assert!(locate_apn(&mut x, &Dict::default()).is_err());

    let stream = Object::Stream(Box::default());
    let d = dict(&[("AP", Object::Dict(dict(&[("N", stream)])))]);
    assert!(locate_apn(&mut x, &d).unwrap().is_none());
}

/// `TestExtractRadioButtonGroupOptionsSingleAppearanceStream` (form_test.go:138): a widget with
/// one appearance stream gives no options, and the value of the group stays as it is.
#[test]
fn radio_single_appearance_stream() {
    let mut x = table(&[10], &[&[10]]);
    let stream = Object::Stream(Box::default());
    let kid = dict(&[("AP", Object::Dict(dict(&[("N", stream)])))]);
    let group = dict(&[
        ("Kids", Object::Array(vec![Object::Dict(kid)])),
        ("V", Object::name("Choice")),
    ]);
    let rbg = with_cx(&mut x, |x, cx| {
        let (opts, explicit) = extract_radio_button_group_options(x, cx, &group).unwrap();
        assert!(opts.is_empty());
        assert!(!explicit);
        extract_radio_button_group(x, cx, 1, &group, "1", "choice", "", false).unwrap()
    });
    assert_eq!(rbg.value, "Choice");
}

/// Radio options from the appearance states of a single widget, without `Off`.
#[test]
fn radio_options_from_appearance_states() {
    let mut x = table(&[10], &[&[10]]);
    let n = dict(&[("a", Object::Integer(0)), ("Off", Object::Integer(0))]);
    put(
        &mut x,
        11,
        dict(&[("AP", Object::Dict(dict(&[("N", Object::Dict(n))])))]),
    );
    let d = dict(&[("Kids", refs(&[11]))]);
    let r = with_cx(&mut x, |x, c| extract_radio_button_group_options(x, c, &d));
    let (opts, explicit) = r.unwrap();
    assert_eq!(opts, ["a"]);
    assert!(!explicit);
}

/// Without a form, the export says so.
#[test]
fn export_without_form_fails() {
    let mut x = XRefTable::new(Config::default());
    let e = export(&mut x).unwrap_err();
    assert!(
        e.to_string().contains("AcroForm Fields: no form available"),
        "{e}"
    );
}

/// The export stops at a cancelled flag.
#[test]
fn export_honours_cancellation() {
    let mut x = table(&[10], &[&[10]]);
    put(&mut x, 10, widget("Tx", "a", &[]));
    let cancel = AtomicBool::new(true);
    let e = export_form(&mut x, "", &WriteEnv::parity(), &cancel).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e}");
    assert!(cancel.load(Ordering::Relaxed));
}

/// `TestExportForm`: the sample forms export.
#[test]
fn export_sample_forms() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/samples/form/demoSinglePage"
    );
    for file in ["english.pdf", "ukrainian.pdf", "person.pdf"] {
        let data = std::fs::read(format!("{dir}/{file}")).unwrap();
        let cfg = Config {
            cmd: Cmd::FillFormFields,
            ..Config::default()
        };
        let cancel = AtomicBool::new(false);
        let mut ctx = api::read_validate_and_optimize(&data, &cfg, &cancel).unwrap();
        let (g, ok) = export_form(&mut ctx.xref, file, &WriteEnv::parity(), &cancel).unwrap();
        assert!(ok, "{file}");
        assert_eq!(g.forms.len(), 1);
        assert_eq!(g.header.source, file);
    }
}
