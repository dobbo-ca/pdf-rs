//! Hostile input that is slow rather than large must be stoppable (docs/safety.md,
//! "Cancellation"). Each call runs on its own thread, the cancel flag is set a moment later, and
//! the call must return soon after, whether it noticed the flag or had already finished.

use pdf::{Config, api};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Runs `f`, sets its cancel flag after 200 ms, and fails if it is still running 3 s later.
fn stops_when_cancelled(f: impl FnOnce(&AtomicBool) + Send + 'static) {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = Arc::clone(&cancel);
    thread::spawn(move || {
        f(&flag);
        let _ = tx.send(());
    });
    thread::sleep(Duration::from_millis(200));
    cancel.store(true, Ordering::Relaxed);
    assert!(
        rx.recv_timeout(Duration::from_secs(3)).is_ok(),
        "still running 3 s after the cancel flag was set"
    );
}

fn read_stops_when_cancelled(data: Vec<u8>) {
    stops_when_cancelled(move |cancel| {
        let _ = api::read(&data, &Config::default(), cancel);
    });
}

/// `objects` (numbers 1.., the first is the catalog) behind a classic cross-reference table.
fn classic_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut f = b"%PDF-1.7\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", f.len()));
        f.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        f.extend_from_slice(o);
        f.extend_from_slice(b"\nendobj\n");
    }
    let xref = f.len();
    table.push_str(&format!(
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    f.extend_from_slice(table.as_bytes());
    f
}

fn catalog() -> Vec<u8> {
    b"<</Type/Catalog/Pages 2 0 R>>".to_vec()
}

fn pages() -> Vec<u8> {
    b"<</Type/Pages/Kids[]/Count 0>>".to_vec()
}

/// A direct `/Info` of a PDF 2.0 file becomes a new object: no number is left above `i64::MAX`.
#[test]
fn direct_info_dict_beside_the_highest_object_number() {
    read_stops_when_cancelled(
        b"%PDF-2.0\n9223372036854775807 0 obj\n<<>>\nendobj\n\
          1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n\
          2 0 obj\n<</Type/Pages/Kids[]/Count 0>>\nendobj\n\
          xref\ntrailer\n<</Size 0/Root 1 0 R/Info<</Title(x)>>>>\nstartxref\n0\n%%EOF\n"
            .to_vec(),
    );
}

/// The keywords arrive in one growth step of the object buffer, behind a megabyte of spaces.
#[test]
fn repeated_stream_keywords_without_a_dictionary_end() {
    let mut body = b"<<".to_vec();
    body.resize(1 << 20, b' ');
    body.extend(b"stream ".repeat(140_000));
    read_stops_when_cancelled(classic_pdf(&[catalog(), pages(), body]));
}

#[test]
fn spaces_after_the_stream_keyword() {
    let mut body = b"<<>>stream".to_vec();
    body.resize(12 << 20, b' ');
    read_stops_when_cancelled(classic_pdf(&[catalog(), pages(), body]));
}

#[test]
fn repeated_endobj_keywords_without_white_space() {
    let mut line = b"endobjX".repeat(500_000);
    line.extend_from_slice(b"xrefX ");
    stops_when_cancelled(move |cancel| {
        let _ = pdf::parse::detect_keywords(cancel, &line);
    });
}

/// The path that a hint stream error names is as long as the keys above the value.
#[test]
fn hint_stream_array_below_a_long_key() {
    let mut body = b"<</Length 0/".to_vec();
    body.resize(body.len() + (1 << 20), b'k');
    body.extend_from_slice(b"[");
    body.extend(b"0 ".repeat(1_000_000));
    body.extend_from_slice(b"]>>stream\n\nendstream");
    let before = classic_pdf(&[catalog(), pages()]);
    let at = find(&before, b"xref\n");
    let lin = format!("<</Linearized 1/H[{at} 1]>>").into_bytes();
    read_stops_when_cancelled(classic_pdf(&[catalog(), pages(), body, lin]));
}

fn find(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).position(|w| w == needle).unwrap()
}
