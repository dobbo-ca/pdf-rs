//! The refusal of a signed form that a caller makes before it fills one. Test code, shared by
//! `examples/oracle.rs` (`formfill`) and `tests/form_caller.rs`; the crate has no such rule.
//! tests/parity/go/oracle/ops.go has the same walk.

use pdf::error::Error;
use pdf::model::XRefTable;
use pdf::object::Object;

/// Whether a dictionary at or below `o` has its own `FT` `Sig` (not an inherited one) and a `V`.
/// Below depth 32 the walk answers no: the `Fields` array is at depth 0, a field of tree level L
/// at 2L-1, its `Kids` array at 2L.
// ponytail: no visit set, so `Kids` that refer back cost up to n^16 steps; fixed test inputs only.
fn signed(x: &mut XRefTable, o: &Object, depth: u32) -> Result<bool, Error> {
    if depth > 32 {
        return Ok(false);
    }
    let o = x.dereference(o)?.clone();
    match &o {
        Object::Array(a) => {
            for kid in a {
                if signed(x, kid, depth + 1)? {
                    return Ok(true);
                }
            }
        }
        Object::Dict(d) => {
            let has_v = d.find(b"V").is_some_and(|v| !v.is_null());
            if has_v && d.name_entry(b"FT") == Some(b"Sig".as_slice()) {
                return Ok(true);
            }
            if let Some(kids) = d.find(b"Kids") {
                return signed(x, kids, depth + 1);
            }
        }
        _ => {}
    }
    Ok(false)
}

/// Whether the form of `x`, which validation sets, is signed.
pub fn signed_form(x: &mut XRefTable) -> Result<bool, Error> {
    let fields = x.form.as_ref().and_then(|f| f.find(b"Fields")).cloned();
    match fields {
        Some(fields) => signed(x, &fields, 0),
        None => Ok(false),
    }
}
