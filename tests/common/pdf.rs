//! The PDF files that the tests build from their objects.

/// A PDF of `objects` (numbers 1..) with a classic cross-reference table; object 1 is the catalog.
/// `trailer` adds entries to the trailer.
pub fn classic_pdf<T: AsRef<[u8]>>(objects: &[T], trailer: &str) -> Vec<u8> {
    let mut f = b"%PDF-1.7\n".to_vec();
    let size = objects.len() + 1;
    let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for (i, o) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", f.len());
        f.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        f.extend_from_slice(o.as_ref());
        f.extend_from_slice(b"\nendobj\n");
    }
    let start = f.len();
    xref +=
        &format!("trailer\n<< /Size {size} /Root 1 0 R {trailer} >>\nstartxref\n{start}\n%%EOF\n");
    f.extend_from_slice(xref.as_bytes());
    f
}
