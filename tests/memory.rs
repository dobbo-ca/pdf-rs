//! The peak resident memory of a call on a hostile document against `Limits::max_alloc`. Its own
//! test binary with one `#[test]`, since the peak is that of the process. It is read from
//! `/proc/self/status`, so this is Linux only.

#![cfg(target_os = "linux")]

use pdf::{Config, Error, Limits, api};
use std::sync::atomic::AtomicBool;

/// The peak resident memory of the process in bytes.
fn peak_rss() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let kib = line.and_then(|l| l.trim().strip_suffix(" kB")).unwrap();
    kib.parse::<u64>().unwrap() * 1024
}

/// The names that the optimizer qualifies with the names of the forms around them
/// (`a.b.c`) grow with the nesting, so they count against `max_alloc` too: 90 nested form
/// XObjects with names of 64 KiB (6 MB) need no 500 MB.
#[test]
fn qualified_names_of_nested_forms_stay_within_max_alloc() {
    const FORMS: usize = 90;
    let name = "n".repeat(64 << 10);
    let resources = |i: usize| format!("/Resources << /XObject << /{name} {i} 0 R >> >>");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] {} >>",
            resources(4)
        ),
    ];
    // No two forms have the same length, so none is compared with the others.
    for i in 0..FORMS {
        let inner = if i + 1 < FORMS {
            resources(i + 5)
        } else {
            String::new()
        };
        objects.push(format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 9 9] /Length {i} {inner} >>\n\
             stream\n{}\nendstream",
            " ".repeat(i)
        ));
    }

    let mut f = b"%PDF-1.7\n".to_vec();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, o) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", f.len());
        f.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let start = f.len();
    let size = objects.len() + 1;
    f.extend_from_slice(xref.as_bytes());
    f.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").as_bytes(),
    );
    drop(objects);

    let cfg = Config {
        limits: Limits {
            max_alloc: 128 << 20,
            ..Limits::default()
        },
        ..Config::default()
    };
    let before = peak_rss();
    let result = api::read_validate_and_optimize(&f, &cfg, &AtomicBool::new(false));
    let grown = peak_rss() - before;
    if let Err(e) = result {
        assert!(matches!(e.root(), Error::Alloc { .. }), "{e}");
    }
    // Twice the limit, for what the allocator itself needs.
    assert!(
        grown <= 2 * cfg.limits.max_alloc,
        "the peak grew by {} MiB with a max_alloc of 128 MiB",
        grown >> 20
    );
}
