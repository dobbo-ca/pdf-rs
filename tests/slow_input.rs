//! The time of validation on small files that refer to one object many times, or that have many
//! fields and annotations. It is linear: the bound is far above the time of a correct call and far
//! below the one of a quadratic walk.

use pdf::{Config, api};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const BOUND: Duration = Duration::from_secs(2);

/// A classic PDF of `objects` (numbers 1..); object 1 is the catalog.
fn pdf_of(objects: &[String]) -> Vec<u8> {
    let mut f = "%PDF-1.7\n".to_string();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", f.len());
        f += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
    }
    let start = f.len();
    let size = objects.len() + 1;
    f += &format!("{xref}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    f.into_bytes()
}

/// A one-page PDF with `catalog` and `page` entries and the objects `rest` (numbers 4..).
fn page_pdf(catalog: &str, page: &str, rest: &[String]) -> Vec<u8> {
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] {page} >>"),
    ];
    objects.extend_from_slice(rest);
    pdf_of(&objects)
}

/// References to the objects `from..from + n`.
fn refs(from: usize, n: usize) -> String {
    (from..from + n).map(|i| format!("{i} 0 R ")).collect()
}

/// Validates `data`, which a quadratic walk takes many times `BOUND` for.
fn check_linear(name: &str, data: &[u8]) {
    let start = Instant::now();
    api::read_and_validate(data, &Config::default(), &AtomicBool::new(false)).unwrap();
    let took = start.elapsed();
    assert!(took < BOUND, "{name}: took {took:?}");
}

/// No field is a page annotation and none matches a widget.
#[test]
fn form_fields_that_match_no_page_annotation_take_linear_time() {
    let n = 6_000;
    let mut rest = vec!["<< >>".to_string(), "[0 0 1 1]".to_string()];
    rest.extend(std::iter::repeat_n(
        "<< /FT /Tx /Kids [] /Rect 5 0 R /AP 4 0 R >>".to_string(),
        n,
    ));
    rest.extend(std::iter::repeat_n(
        "<< /Subtype /Widget /Rect 5 0 R >>".to_string(),
        n,
    ));
    let data = page_pdf(
        &format!("/AcroForm << /DA (/F 1 Tf) /Fields [{}] >>", refs(6, n)),
        &format!("/Annots [{}]", refs(6 + n, n)),
        &rest,
    );
    check_linear("form fields", &data);
}

/// `W` of a CID font refers to one long number array many times.
#[test]
fn font_widths_of_references_to_one_array_take_linear_time() {
    let many = "4 0 R ".repeat(20_000);
    let numbers = format!("[{}]", "1 ".repeat(100_000));
    let font = format!(
        "<< /Type /Font /Subtype /Type0 /BaseFont /F /Encoding /Identity-H /DescendantFonts [\
         << /Type /Font /Subtype /CIDFontType2 /BaseFont /F /W [{many}] \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
         /FontDescriptor << /Type /FontDescriptor /FontName /F /Flags 4 /FontBBox [0 0 1 1] \
         /ItalicAngle 0 /Ascent 1 /Descent 0 /CapHeight 1 /StemV 1 >> >>] >>"
    );
    let data = page_pdf(
        "",
        "/Resources << /Font << /F 5 0 R >> >>",
        &[numbers, font],
    );
    check_linear("W", &data);
}

#[test]
fn an_ink_list_of_references_to_one_array_takes_linear_time() {
    let many = "4 0 R ".repeat(20_000);
    let numbers = format!("[{}]", "1 ".repeat(100_000));
    let ink = format!("<< /Subtype /Ink /Rect [0 0 1 1] /InkList [{many}] >>");
    check_linear("InkList", &page_pdf("", "/Annots [5 0 R]", &[numbers, ink]));
}

#[test]
fn annotations_with_a_page_entry_take_linear_time() {
    let n = 40_000;
    let annot = "<< /Subtype /Text /Rect [0 0 1 1] /P 3 0 R >>".to_string();
    let data = page_pdf("", &format!("/Annots [{}]", refs(4, n)), &vec![annot; n]);
    check_linear("P entries", &data);
}
