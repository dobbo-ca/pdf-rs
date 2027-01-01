//! The sequence of a caller over the public API, export then fill: the refusal of a signed form
//! (common/signed.rs), the dropped rights and the write-through of an indirect `AcroForm`, a check
//! box whose `D` and `N` states differ, a core font field that needs Roboto, and the cancel flag
//! of each step. The documents are those of `forms` in tests/parity/go/oracle/gen.go, which the
//! parity run compares with Go.

#[path = "common/signed.rs"]
mod signed;

use pdf::error::Error;
use pdf::form::{self, Form};
use pdf::model::Context;
use pdf::object::{Dict, Object};
use pdf::{Cmd, Config, WriteEnv, api};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// A text field `name`, merged with its widget.
const TEXT: &str =
    "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [0 0 100 20] /P 3 0 R >>";

const HELV: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

const SIG: &str = "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached \
     /ByteRange [0 0 0 0] /Contents <00> >>";

const EMPTY: &str = "<< /Length 0 >>\nstream\n\nendstream";

/// The `AcroForm` entries of a form that shows text in Helvetica, the object `font`.
fn defaults(font: usize) -> String {
    format!("/DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv {font} 0 R >> >>")
}

/// A document of one page with the annotations `annots`, the catalog entries `catalog` and the
/// objects `rest`, numbered from 4.
fn doc(catalog: &str, annots: &str, rest: &[String]) -> Vec<u8> {
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [{annots}] >>"),
    ];
    objects.extend_from_slice(rest);

    let mut f = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(f.len());
        f.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = f.len();
    f.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        f.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    f.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    f
}

/// The text field alone (object 4, the font 5).
fn text_doc() -> Vec<u8> {
    let catalog = format!("/AcroForm << /Fields [4 0 R] {} >>", defaults(5));
    doc(&catalog, "4 0 R", &[TEXT.to_string(), HELV.to_string()])
}

/// The text field, and a signed signature field at level `level` of the field tree (the objects
/// from 6 on).
fn signed_doc(level: usize) -> Vec<u8> {
    let mut rest = vec![TEXT.to_string(), HELV.to_string()];
    let leaf = 5 + level;
    for num in 6..=leaf {
        let parent = if num == 6 {
            String::new()
        } else {
            format!("/Parent {} 0 R", num - 1)
        };
        rest.push(if num < leaf {
            format!("<< /T (f{num}) /Kids [{} 0 R] {parent} >>", num + 1)
        } else {
            format!(
                "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Rect [0 0 100 50] /P 3 0 R \
                 {parent} /V {SIG} >>"
            )
        });
    }
    let catalog = format!(
        "/AcroForm << /Fields [4 0 R 6 0 R] /SigFlags 1 {} >>",
        defaults(5)
    );
    doc(&catalog, &format!("4 0 R {leaf} 0 R"), &rest)
}

fn config() -> Config {
    Config {
        cmd: Cmd::FillFormFields,
        ..Config::default()
    }
}

fn export(ctx: &mut Context) -> Form {
    let cancel = AtomicBool::new(false);
    let env = WriteEnv::parity();
    let (mut group, ok) = form::export_form(&mut ctx.xref, "", &env, &cancel).unwrap();
    assert!(ok);
    group.forms.remove(0)
}

/// The caller's sequence on `data` with `set` applied to the exported form: a read of the output,
/// or `None` for a signed form.
fn fill(data: &[u8], set: impl FnOnce(&mut Form)) -> Option<Context> {
    let cancel = AtomicBool::new(false);
    let env = WriteEnv::parity();
    let mut ctx = api::read_validate_and_optimize(data, &config(), &cancel).unwrap();
    if signed::signed_form(&mut ctx.xref).unwrap() {
        return None;
    }
    let mut f = export(&mut ctx);
    set(&mut f);
    ctx.xref.remove_signature();
    form::drop_form_rights(&mut ctx);
    form::fill_form(&mut ctx, &f, &env, &cancel).unwrap();
    api::validate_context(&mut ctx, &cancel).unwrap();
    let out = api::write_context(&mut ctx, &env, &cancel).unwrap();
    Some(api::read_validate_and_optimize(&out, &config(), &cancel).unwrap())
}

/// Sets every text field to `value`.
fn text(value: &str) -> impl FnOnce(&mut Form) {
    move |f| {
        for t in &mut f.text_fields {
            t.value = value.to_string();
        }
    }
}

/// The dictionary of the first field of the form.
fn first_field(ctx: &mut Context) -> Dict {
    let x = &mut ctx.xref;
    let fields = x.form.as_ref().unwrap().find(b"Fields").cloned().unwrap();
    let fields = x.dereference(&fields).unwrap().clone();
    let Object::Array(fields) = fields else {
        panic!("Fields is no array");
    };
    x.dereference_dict(&fields[0]).unwrap().unwrap().clone()
}

/// A signed field down to depth 32 (level 16) is refused; one level further it is missed.
#[test]
fn signed_fields_are_refused_down_to_depth_32() {
    assert!(fill(&signed_doc(16), text("x")).is_none());

    let mut ctx = fill(&signed_doc(17), text("x")).expect("level 17 is missed");
    assert_eq!(export(&mut ctx).text_fields[0].value, "x");
    let form = ctx.xref.form.as_ref().unwrap();
    assert!(form.find(b"SigFlags").is_none());
}

/// `SigFlags` without a signed field, in an indirect `AcroForm` with `XFA` and `Perms`: the
/// output has the direct form without them.
#[test]
fn rights_are_dropped_from_an_indirect_form() {
    let form = format!(
        "<< /Fields [4 0 R] /SigFlags 1 /XFA 7 0 R {} >>",
        defaults(5)
    );
    let rest = [TEXT.to_string(), HELV.to_string(), form, EMPTY.to_string()];
    let catalog = "/AcroForm 6 0 R /Perms << /UR3 << /Type /Sig >> >>";
    let mut ctx = fill(&doc(catalog, "4 0 R", &rest), text("x")).unwrap();

    assert_eq!(export(&mut ctx).text_fields[0].value, "x");
    let root = ctx.xref.catalog().unwrap();
    assert!(matches!(root.find(b"AcroForm"), Some(Object::Dict(_))));
    assert!(root.find(b"Perms").is_none());
    let form = ctx.xref.form.as_ref().unwrap();
    assert!(form.find(b"SigFlags").is_none());
    assert!(form.find(b"XFA").is_none());
}

/// The on state of a check box comes from `D`, not from `N`.
#[test]
fn check_box_takes_the_state_of_d() {
    let cb = "<< /Type /Annot /Subtype /Widget /FT /Btn /T (cb) /V /Off /AS /Off /DV /Y \
              /Rect [0 0 20 20] /P 3 0 R /AP << /N << /Yes 5 0 R /Off 5 0 R >> \
              /D << /Y 5 0 R /Off 5 0 R >> >> >>";
    let x_object = "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\n\
                    stream\n\nendstream";
    let rest = [cb.to_string(), x_object.to_string()];
    let data = doc("/AcroForm << /Fields [4 0 R] >>", "4 0 R", &rest);
    let mut ctx = fill(&data, |f| f.check_boxes[0].value = true).unwrap();

    let d = first_field(&mut ctx);
    assert_eq!(d.name_entry(b"V"), Some(b"Y".as_slice()));
    assert_eq!(d.name_entry(b"AS"), Some(b"Y".as_slice()));
}

/// A Helvetica field filled with Cyrillic text is shown in an embedded Type 0 font.
#[test]
fn a_core_font_field_that_needs_unicode_is_shown_in_type0() {
    let value = "\u{41a}\u{438}\u{457}\u{432}";
    let mut ctx = fill(&text_doc(), text(value)).unwrap();
    assert_eq!(export(&mut ctx).text_fields[0].value, value);

    let d = first_field(&mut ctx);
    let n = d.dict_entry(b"AP").unwrap().find(b"N").cloned().unwrap();
    let sd = ctx.xref.dereference_stream_dict(&n).unwrap().0.unwrap();
    let resources = sd.dict.dict_entry(b"Resources").unwrap();
    let fonts = resources.dict_entry(b"Font").unwrap();
    let font = fonts.indirect_ref_entry(b"F0").unwrap();
    let font = ctx.xref.dereference_dict_ref(font).unwrap().unwrap();
    assert_eq!(font.name_entry(b"Subtype"), Some(b"Type0".as_slice()));
}

/// Every step of the sequence returns `Cancelled` for a set flag.
#[test]
fn each_step_stops_at_a_cancelled_flag() {
    let data = text_doc();
    let never = AtomicBool::new(false);
    let set = AtomicBool::new(true);
    let env = WriteEnv::parity();
    let cancelled =
        |e: Option<Error>| matches!(e.as_ref().map(Error::root), Some(Error::Cancelled));

    let read = api::read_validate_and_optimize(&data, &config(), &set);
    assert!(cancelled(read.err()));
    let mut ctx = api::read_validate_and_optimize(&data, &config(), &never).unwrap();
    assert!(cancelled(
        form::export_form(&mut ctx.xref, "", &env, &set).err()
    ));
    let f = export(&mut ctx);
    assert!(cancelled(form::fill_form(&mut ctx, &f, &env, &set).err()));
    assert!(cancelled(api::validate_context(&mut ctx, &set).err()));
    assert!(cancelled(api::write_context(&mut ctx, &env, &set).err()));
}

/// Runs `call` on a thread, sets its cancel flag after `delay`, and returns whether the call then
/// ends within 5 seconds, done or cancelled.
fn stops_after_cancel(
    delay: Duration,
    call: impl FnOnce(&AtomicBool) -> Result<(), Error> + Send + 'static,
) -> bool {
    let cancel = Arc::new(AtomicBool::new(false));
    let (done, wait) = mpsc::channel();
    let flag = cancel.clone();
    std::thread::spawn(move || done.send(call(&flag)).ok());
    std::thread::sleep(delay);
    cancel.store(true, Ordering::Relaxed);
    match wait.recv_timeout(Duration::from_secs(5)) {
        Ok(Err(e)) => {
            assert!(matches!(e.root(), Error::Cancelled), "{e}");
            true
        }
        r => r.is_ok(),
    }
}

/// 20,000 options that all refer to one blank string of 1 MiB: the cancel flag stops the export
/// and the fill between two options.
#[test]
fn options_that_share_a_long_string_stop_at_the_cancel_flag() {
    let combo = "<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (cb) /Opt 5 0 R \
                 /Rect [0 0 100 20] /P 3 0 R >>";
    let rest = [
        combo.to_string(),
        format!("[{}]", "6 0 R ".repeat(20_000)),
        format!("({})", " ".repeat(1 << 20)),
    ];
    let data = doc("/AcroForm << /Fields [4 0 R] >>", "4 0 R", &rest);
    let read = || {
        let never = AtomicBool::new(false);
        api::read_validate_and_optimize(&data, &config(), &never).unwrap()
    };
    let delay = Duration::from_millis(100);

    let mut ctx = read();
    let export = stops_after_cancel(delay, move |cancel| {
        form::export_form(&mut ctx.xref, "", &WriteEnv::parity(), cancel).map(drop)
    });
    let mut ctx = read();
    let fill = stops_after_cancel(delay, move |cancel| {
        form::fill_form(&mut ctx, &Form::default(), &WriteEnv::parity(), cancel).map(drop)
    });
    assert!(export && fill, "export: {export}, fill: {fill}");
}

/// A fill with the values of the export leaves a radio button group as it is, also if the name of
/// its state is not UTF-8 (`M\xe4nnlich` in PDFDocEncoding) or an earlier kid has the same text.
#[test]
fn an_unchanged_radio_button_keeps_its_state() {
    for (other, state, want) in [
        ("Frau", "Mann", b"Mann".as_slice()),
        ("Frau", "M#e4nnlich", b"M\xe4nnlich"),
        ("A#e4", "A#e5", b"A\xe5"),
    ] {
        let kid = |on: &str, selected: &str| {
            format!(
                "<< /Type /Annot /Subtype /Widget /Parent 4 0 R /AS /{selected} \
                 /Rect [0 0 20 20] /P 3 0 R /AP << /N << /{on} 7 0 R /Off 7 0 R >> >> >>"
            )
        };
        let x_object = "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\n\
                        stream\n\nendstream";
        let rest = [
            format!("<< /FT /Btn /Ff 32768 /T (rg) /V /{state} /Kids [5 0 R 6 0 R] >>"),
            kid(other, "Off"),
            kid(state, state),
            x_object.to_string(),
        ];
        let data = doc("/AcroForm << /Fields [4 0 R] >>", "5 0 R 6 0 R", &rest);
        let mut ctx = fill(&data, |_| {}).unwrap();

        let d = first_field(&mut ctx);
        let kid = d.array_entry(b"Kids").unwrap()[1].clone();
        let kid = ctx.xref.dereference_dict(&kid).unwrap().unwrap();
        let (v, selected) = (d.name_entry(b"V"), kid.name_entry(b"AS"));
        assert_eq!((v, selected), (Some(want), Some(want)), "{state}");
    }
}
