//! Lazy image stream bytes (`api::read_lazy`, pdf-go 9a5424da lazyimage_test.go): a lazy read
//! leaves the encoded bytes of image streams unloaded, `api::load_stream_raw` and the image
//! decode load them on demand, and the ledger holds them only as long as the loaded copy lives.

use pdf::filter::{FLATE, Parms, new_filter};
use pdf::model::Context;
use pdf::object::{Object, Ref, StreamDict};
use pdf::{Config, Error, Mem, WriteEnv, api};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Appends object `body` (and `stream` data) to `b`, recording its offset.
fn obj(b: &mut Vec<u8>, offs: &mut Vec<usize>, body: &str, stream: Option<&[u8]>) {
    offs.push(b.len());
    b.extend_from_slice(format!("{} 0 obj\n{body}", offs.len()).as_bytes());
    if let Some(s) = stream {
        b.extend_from_slice(b"\nstream\n");
        b.extend_from_slice(s);
        b.extend_from_slice(b"\nendstream");
    }
    b.extend_from_slice(b"\nendobj\n");
}

/// The classic cross-reference table and trailer of the objects at `offs`.
fn finish(mut b: Vec<u8>, offs: &[usize]) -> Vec<u8> {
    let x = b.len();
    let mut t = format!("xref\n0 {}\n0000000000 65535 f \n", offs.len() + 1);
    for o in offs {
        let _ = writeln!(t, "{o:010} 00000 n ");
    }
    let _ = write!(
        t,
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n",
        offs.len() + 1
    );
    b.extend_from_slice(t.as_bytes());
    b
}

/// `lazyImagePDFType`: `pages` one-image pages; image `i` is `n` bytes of `i`-dependent noise and
/// is object `5 + 3 * i`. `typ` is the image dictionary's `/Type` entry (empty: none).
fn lazy_image_pdf(pages: usize, n: usize, typ: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut b = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 3 + i * 3)).collect();
    obj(&mut b, &mut offs, "<</Type/Catalog/Pages 2 0 R>>", None);
    let pages_dict = format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>");
    obj(&mut b, &mut offs, &pages_dict, None);
    let mut imgs = Vec::new();
    for i in 0..pages {
        let base = 3 + i * 3;
        let page = format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 10 10]/Contents {} 0 R\
             /Resources<</XObject<</I {} 0 R>>>>>>",
            base + 1,
            base + 2
        );
        obj(&mut b, &mut offs, &page, None);
        let c = "q 10 0 0 10 0 0 cm /I Do Q";
        let contents = format!("<</Length {}>>", c.len());
        obj(&mut b, &mut offs, &contents, Some(c.as_bytes()));
        let img: Vec<u8> = (0..n).map(|j| (j * 31 + i * 7 + (j >> 8)) as u8).collect();
        let dict = format!(
            "<<{typ}/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceGray/BitsPerComponent 8\
             /Filter/DCTDecode/Length {n}>>"
        );
        obj(&mut b, &mut offs, &dict, Some(&img));
        imgs.push(img);
    }
    (finish(b, &offs), imgs)
}

fn never() -> AtomicBool {
    AtomicBool::new(false)
}

fn read_lazy(pdf: &[u8], cfg: &Config) -> Context {
    api::read_lazy(Arc::new(pdf.to_vec()), cfg, &never()).unwrap()
}

/// The clone of object `num` that decoding works on.
fn stream_of(ctx: &mut Context, num: i64) -> StreamDict {
    let r = Object::Ref(Ref { num, generation: 0 });
    ctx.xref.dereference_stream_dict(&r).unwrap().0.unwrap()
}

fn raw(sd: &StreamDict) -> Option<&[u8]> {
    sd.raw.as_deref()
}

/// Image bytes are not retained by a lazy read, load on demand, and equal the eager bytes.
#[test]
fn lazy_image_streams() {
    const PAGES: usize = 24;
    const N: usize = 512 << 10;
    let (pdf, imgs) = lazy_image_pdf(PAGES, N, "/Type/XObject");
    let total = (PAGES * N) as u64;
    let cancel = never();

    let mut ctx = read_lazy(&pdf, &Config::default());
    let mem = ctx.xref.mem().clone();
    let baseline = mem.used();
    assert!(
        baseline < total / 10,
        "lazy read holds {baseline} of {total} stream bytes"
    );

    for (i, img) in imgs.iter().enumerate() {
        let mut sd = stream_of(&mut ctx, 5 + 3 * i as i64);
        assert!(sd.raw.is_none(), "image {i}: raw loaded by lazy read");
        api::load_stream_raw(&ctx, &mut sd, &cancel).unwrap();
        assert_eq!(
            raw(&sd),
            Some(img.as_slice()),
            "image {i}: lazy bytes differ"
        );
        assert!(mem.used() >= baseline + N as u64);
        // Loading again does nothing.
        api::load_stream_raw(&ctx, &mut sd, &cancel).unwrap();
        drop(sd);
        assert_eq!(mem.used(), baseline, "image {i}: bytes still charged");
    }

    let mut eager = api::read(&pdf, &Config::default(), &cancel).unwrap();
    assert_eq!(raw(&stream_of(&mut eager, 5)), Some(imgs[0].as_slice()));
}

/// `/Type` is optional on an image XObject: a stream with only `/Subtype /Image` is still lazy.
#[test]
fn lazy_image_streams_no_type() {
    let (pdf, imgs) = lazy_image_pdf(2, 4 << 10, "");
    let mut ctx = read_lazy(&pdf, &Config::default());
    for (i, img) in imgs.iter().enumerate() {
        let mut sd = stream_of(&mut ctx, 5 + 3 * i as i64);
        assert!(sd.raw.is_none(), "image {i} without /Type: raw loaded");
        api::load_stream_raw(&ctx, &mut sd, &never()).unwrap();
        assert_eq!(
            raw(&sd),
            Some(img.as_slice()),
            "image {i}: lazy bytes differ"
        );
    }
}

fn flate(data: &[u8]) -> Vec<u8> {
    let f = new_filter(FLATE, Parms::new(), None).unwrap();
    let out = f.encode(data, &Mem::with_max(1 << 30), &never()).unwrap();
    out.as_slice().to_vec()
}

/// A one-page PDF whose image is object 4 and, if `smask` is set, has `smask` as its `/SMask`
/// (object 5).
fn image_pdf(dict: &str, img: &[u8], smask: Option<&[u8]>) -> Vec<u8> {
    let mut b = b"%PDF-1.4\n".to_vec();
    let mut offs = Vec::new();
    obj(&mut b, &mut offs, "<</Type/Catalog/Pages 2 0 R>>", None);
    obj(
        &mut b,
        &mut offs,
        "<</Type/Pages/Count 1/Kids[3 0 R]>>",
        None,
    );
    let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 10 10]\
                /Resources<</XObject<</I 4 0 R>>>>>>";
    obj(&mut b, &mut offs, page, None);
    let sm = if smask.is_some() { "/SMask 5 0 R" } else { "" };
    let d = format!("<<{dict}{sm}/Length {}>>", img.len());
    obj(&mut b, &mut offs, &d, Some(img));
    if let Some(m) = smask {
        let d = format!("<<{dict}/Length {}>>", m.len());
        obj(&mut b, &mut offs, &d, Some(m));
    }
    finish(b, &offs)
}

/// What `extract_image` renders for object 4 of `pdf`, read lazily or not.
fn render(pdf: &[u8], lazy: bool) -> Vec<u8> {
    let cancel = never();
    let mut ctx = if lazy {
        read_lazy(pdf, &Config::default())
    } else {
        api::read(pdf, &Config::default(), &cancel).unwrap()
    };
    // `extract_image` loads the bytes of a lazy document itself.
    let mut sd = stream_of(&mut ctx, 4);
    assert_eq!(sd.raw.is_none(), lazy);
    let im = api::extract_image(&mut ctx, &mut sd, b"I", 4, &cancel).unwrap();
    im.unwrap().data
}

/// A Flate image with a Flate `/SMask` renders the same lazy as eager: the mask is a deferred
/// image stream too.
#[test]
fn lazy_image_soft_mask() {
    const W: usize = 8;
    const H: usize = 4;
    let pix: Vec<u8> = (0..W * H).map(|i| (i * 9) as u8).collect();
    let mask: Vec<u8> = (0..W * H)
        .map(|i| 255u8.wrapping_sub((i * 5) as u8))
        .collect();
    let dict = format!(
        "/Type/XObject/Subtype/Image/Width {W}/Height {H}/ColorSpace/DeviceGray\
         /BitsPerComponent 8/Filter/FlateDecode"
    );
    let pdf = image_pdf(&dict, &flate(&pix), Some(&flate(&mask)));
    let want = render(&pdf, false);
    assert!(!want.is_empty());
    assert_eq!(render(&pdf, true), want);
}

/// An image without a filter skips the decode hook; `extract_image` loads it itself.
#[test]
fn lazy_unfiltered_image_extracts() {
    let dict = "/Type/XObject/Subtype/Image/Width 2/Height 2/ColorSpace/DeviceGray\
                /BitsPerComponent 8";
    let pdf = image_pdf(dict, &[0, 85, 170, 255], None);
    let want = render(&pdf, false);
    assert!(!want.is_empty());
    assert_eq!(render(&pdf, true), want);
}

/// The read charges the declared length of a deferred stream, as an eager read charges what it
/// reads, and a load charges it no second time.
#[test]
fn lazy_read_charges_declared_length() {
    let (pdf, imgs) = lazy_image_pdf(2, 4 << 10, "/Type/XObject");
    let mut cfg = Config::default();
    cfg.limits.max_stream_total_bytes = 1 << 40;
    let total = read_lazy(&pdf, &cfg).xref.budget().streams;
    assert!(total >= (imgs.len() * (4 << 10)) as i64);

    cfg.limits.max_stream_total_bytes = (total - 1) as u64;
    let err = api::read_lazy(Arc::new(pdf.clone()), &cfg, &never()).unwrap_err();
    assert!(err.is_limit_exceeded(), "{err}");

    cfg.limits.max_stream_total_bytes = total as u64;
    let mut ctx = read_lazy(&pdf, &cfg);
    for (i, img) in imgs.iter().enumerate() {
        let mut sd = stream_of(&mut ctx, 5 + 3 * i as i64);
        api::load_stream_raw(&ctx, &mut sd, &never()).unwrap();
        assert_eq!(raw(&sd), Some(img.as_slice()));
    }
    assert_eq!(ctx.xref.budget().streams, total);
}

/// A length over `max_stream_bytes` is an error of the load, not of the read.
#[test]
fn lazy_load_enforces_max_stream_bytes() {
    let (pdf, _) = lazy_image_pdf(1, 4 << 10, "/Type/XObject");
    let mut cfg = Config::default();
    cfg.limits.max_stream_bytes = 1000;
    let mut ctx = read_lazy(&pdf, &cfg);
    let mut sd = stream_of(&mut ctx, 5);
    let err = api::load_stream_raw(&ctx, &mut sd, &never()).unwrap_err();
    assert!(err.to_string().contains("exceeds maximum"), "{err}");
    assert!(sd.raw.is_none());
}

#[test]
fn lazy_load_cancelled() {
    let (pdf, _) = lazy_image_pdf(1, 4 << 10, "/Type/XObject");
    let mut ctx = read_lazy(&pdf, &Config::default());
    let mut sd = stream_of(&mut ctx, 5);
    let cancel = never();
    cancel.store(true, Ordering::Relaxed);
    let err = api::load_stream_raw(&ctx, &mut sd, &cancel).unwrap_err();
    assert!(matches!(err.root(), Error::Cancelled), "{err}");
    assert!(sd.raw.is_none());
}

#[test]
fn load_stream_raw_without_source_errors() {
    let (pdf, imgs) = lazy_image_pdf(1, 4 << 10, "/Type/XObject");
    let mut ctx = api::read(&pdf, &Config::default(), &never()).unwrap();
    let mut sd = stream_of(&mut ctx, 5);
    // A loaded stream is left as it is.
    api::load_stream_raw(&ctx, &mut sd, &never()).unwrap();
    assert_eq!(raw(&sd), Some(imgs[0].as_slice()));
    sd.raw = None;
    let err = api::load_stream_raw(&ctx, &mut sd, &never()).unwrap_err();
    assert!(err.to_string().contains("not deferred"), "{err}");
}

/// Go hashes unloaded bytes as empty and can merge distinct images; pdf-rs refuses.
#[test]
fn lazy_optimize_refused() {
    let (pdf, _) = lazy_image_pdf(2, 4 << 10, "/Type/XObject");
    let mut ctx = read_lazy(&pdf, &Config::default());
    ctx.xref.ensure_page_count().unwrap();
    let err = pdf::optimize::optimize_xref_table(&mut ctx, &never()).unwrap_err();
    assert!(matches!(err.root(), Error::UnsupportedResource), "{err}");
}

/// Go sets `LoadRaw` only when a stream was deferred; a lazy read of a file with no image streams
/// optimizes as an eager one.
#[test]
fn lazy_optimize_without_deferred_streams() {
    let pdf = image_pdf("/Type/XObject/Subtype/Form/BBox[0 0 1 1]", b"q Q", None);
    let mut ctx = read_lazy(&pdf, &Config::default());
    ctx.xref.ensure_page_count().unwrap();
    pdf::optimize::optimize_xref_table(&mut ctx, &never()).unwrap();
}

/// Writing a lazy document fails, as in Go: the unloaded stream writes 0 bytes.
#[test]
fn lazy_write_errors() {
    let (pdf, _) = lazy_image_pdf(1, 4 << 10, "/Type/XObject");
    let mut ctx = read_lazy(&pdf, &Config::default());
    let err = api::write_context(&mut ctx, &WriteEnv::parity(), &never()).unwrap_err();
    assert!(err.to_string().contains("0 bytes written"), "{err}");
}
