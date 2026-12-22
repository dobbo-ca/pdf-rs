//! The ToUnicode CMap of an embedded subset font: its text and the glyph IDs read back from it
//! (Go: pdfcpu/font/fontDict.go `bf`, `toUnicodeCMap` and `usedGIDsFromCMap`). Go's `bf` can
//! also list every glyph of the font; embedding reaches only the subset.

use super::TTFLight;
use crate::error::Error;
use crate::write::check;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Write as _;
use std::sync::atomic::AtomicBool;

const PROLOGUE: &str = "/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo <<
\t/Registry (Adobe)
\t/Ordering (UCS)
\t/Supplement 0
>> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
";

const CODE_SPACE: &str = "1 begincodespacerange
<0000> <FFFF>
endcodespacerange
";

const EPILOGUE: &str = "endcmap
CMapName currentdict /CMap defineresource pop
end
end";

const CODE_SPACE_END: &[u8] = b"endcodespacerange";

/// The most bytes of one line (Go `bufio.MaxScanTokenSize`).
const MAX_LINE: usize = 64 << 10;

/// `bf`: the `bfchar` blocks of the glyphs `used`. A block holds at most 100 mappings, and no
/// glyph is one empty block.
fn bf(b: &mut Vec<u8>, font: &TTFLight, used: &BTreeSet<u16>) {
    let gids: Vec<u16> = used.iter().copied().collect();
    let empty: Option<&[u16]> = gids.is_empty().then_some(&[]);
    for block in gids.chunks(100).chain(empty) {
        // Writing to a `Vec` does not fail.
        let _ = writeln!(b, "{} beginbfchar", block.len());
        for gid in block {
            let _ = write!(b, "<{gid:04X}> <");
            let u = font.to_unicode.get(gid).copied().unwrap_or(0);
            let c = char::from_u32(u).unwrap_or(char::REPLACEMENT_CHARACTER);
            for v in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(b, "{v:04X}");
            }
            let _ = writeln!(b, ">");
        }
        b.extend_from_slice(b"endbfchar\n");
    }
}

/// The content of the ToUnicode CMap of the glyphs `used`: at most 65535 of them, so about
/// 1.5 MiB.
pub(super) fn to_unicode_cmap(font: &TTFLight, used: &BTreeSet<u16>) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(PROLOGUE.as_bytes());
    b.extend_from_slice(CODE_SPACE.as_bytes());
    bf(&mut b, font, used);
    b.extend_from_slice(EPILOGUE.as_bytes());
    b
}

fn corrupt(msg: impl std::fmt::Display) -> Error {
    Error::Corrupt(format!("corrupt CMap: {msg}"))
}

/// `scanCMapLine`: the next line, without its end.
fn scan_line<'a>(
    lines: &mut impl Iterator<Item = &'a [u8]>,
    phase: &str,
    cancel: &AtomicBool,
) -> Result<Cow<'a, str>, Error> {
    check(cancel)?;
    let Some(line) = lines.next() else {
        return Err(corrupt(format!("{phase}: unexpected EOF")));
    };
    // A line and its end fit in Go's buffer; a last line without one must leave room to see the
    // end of input.
    let max = if line.ends_with(b"\n") {
        MAX_LINE
    } else {
        MAX_LINE - 1
    };
    if line.len() > max {
        return Err(corrupt(format!("{phase}: token too long")));
    }
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    Ok(String::from_utf8_lossy(line))
}

/// The two fields of `line`, if it has exactly two.
fn two_fields(line: &str) -> Option<(&str, &str)> {
    let mut f = line.split_whitespace();
    match (f.next(), f.next(), f.next()) {
        (Some(a), Some(b), None) => Some((a, b)),
        _ => None,
    }
}

/// `cmapBFCharCount`.
fn bf_char_count(line: &str) -> Result<i64, Error> {
    let Some((count, "beginbfchar")) = two_fields(line) else {
        return Err(corrupt("invalid beginbfchar header"));
    };
    match count.parse::<i64>() {
        Ok(n) if n >= 0 => Ok(n),
        _ => Err(corrupt("invalid beginbfchar count")),
    }
}

/// The inside of `<..>`.
fn bracketed(s: &str) -> Option<&str> {
    s.strip_prefix('<')?.strip_suffix('>')
}

fn is_hex(s: &str) -> bool {
    s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `cmapGID`: the source code of a `bfchar` mapping.
fn mapping_gid(line: &str) -> Result<u16, Error> {
    let Some((src, dst)) = two_fields(line) else {
        return Err(corrupt("invalid bfchar token count"));
    };
    let Some(src) = bracketed(src).filter(|s| s.len() == 4) else {
        return Err(corrupt("invalid bfchar source"));
    };
    let gid = u16::from_str_radix(src, 16).ok().filter(|_| is_hex(src));
    let Some(gid) = gid else {
        return Err(corrupt("invalid bfchar source code"));
    };
    let Some(dst) = bracketed(dst).filter(|s| s.len().is_multiple_of(2)) else {
        return Err(corrupt("invalid bfchar destination"));
    };
    if !is_hex(dst) {
        return Err(corrupt("invalid bfchar destination code"));
    }
    Ok(gid)
}

/// `usedGIDsFromCMap`: the glyph IDs that a ToUnicode CMap maps.
pub(super) fn used_gids_from_cmap(
    cmap: &[u8],
    cancel: &AtomicBool,
) -> Result<BTreeSet<u16>, Error> {
    let mut windows = cmap.windows(CODE_SPACE_END.len());
    let Some(at) = windows.position(|w| w == CODE_SPACE_END) else {
        return Err(corrupt("missing codespace range"));
    };
    let rest = cmap.get(at + CODE_SPACE_END.len()..).unwrap_or_default();
    let skip = rest.iter().take_while(|&&b| b == b'\r' || b == b'\n');
    let rest = rest.get(skip.count()..).unwrap_or_default();
    let mut lines = rest.split_inclusive(|&b| b == b'\n');
    let mut header = scan_line(&mut lines, "read beginbfchar header", cancel)?;
    let mut gids = BTreeSet::new();
    loop {
        let count = bf_char_count(&header)?;
        for _ in 0..count {
            let line = scan_line(&mut lines, "read bfchar mapping", cancel)?;
            gids.insert(mapping_gid(&line)?);
        }
        let line = scan_line(&mut lines, "read endbfchar", cancel)?;
        if !line.split_whitespace().eq(["endbfchar"]) {
            return Err(corrupt("expected endbfchar"));
        }
        header = scan_line(&mut lines, "read next CMap block", cancel)?;
        if header.split_whitespace().eq(["endcmap"]) {
            return Ok(gids);
        }
        if count < 100 {
            return Err(corrupt("unexpected bfchar block"));
        }
    }
}

/// `pdfcpu/font/fontDict_test.go`, the CMap cases.
#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;

    static GO: AtomicBool = AtomicBool::new(false);

    fn parse(cmap: &str) -> Result<Vec<u16>, Error> {
        used_gids_from_cmap(cmap.as_bytes(), &GO).map(|g| g.into_iter().collect())
    }

    #[test]
    fn used_gids() {
        let cmap = "endcodespacerange\r\n2 beginbfchar\n<0001> <0041>\n<00FF> <0042>\nendbfchar\nendcmap";
        assert_eq!(parse(cmap), Ok(vec![1, 255]));
        let stop = AtomicBool::new(true);
        assert_eq!(used_gids_from_cmap(cmap.as_bytes(), &stop), Err(Error::Cancelled));
    }

    #[test]
    fn malformed_and_truncated_input() {
        let bodies = [
            "1 beginbfchar",
            "endcodespacerange\n1 beginbfchar extra",
            "endcodespacerange\n1 beginbfrange",
            "endcodespacerange\nno beginbfchar",
            "endcodespacerange\n-1 beginbfchar",
            "endcodespacerange\n1 beginbfchar\n<0001>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<01> <0041>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n0001> <0041>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<ZZZZ> <0041>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<+001> <0041>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<0001> 0041>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<0001> <ZZZZ>\nendbfchar\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<0001> <0041>\nendbfchar extra\nendcmap",
            "endcodespacerange\n1 beginbfchar\n<0001> <0041>\nendbfchar\n1 beginbfchar",
            "endcodespacerange",
            "endcodespacerange\n1 beginbfchar",
            "endcodespacerange\n2 beginbfchar\n<0001> <0041>",
            "endcodespacerange\n1 beginbfchar\n<0001> <0041>",
            "endcodespacerange\n1 beginbfchar\n<0001> <0041>\nendbfchar",
            "endcodespacerange\n9223372036854775807 beginbfchar\n<0001> <0041>",
        ];
        for body in bodies {
            let err = parse(body).unwrap_err().to_string();
            assert!(err.starts_with("corrupt CMap"), "{body}: {err}");
        }
    }

    #[test]
    fn long_line_is_a_scan_failure() {
        let cmap = format!("endcodespacerange\n{}", "1".repeat(70_000));
        let err = parse(&cmap).unwrap_err().to_string();
        assert!(err.contains("read beginbfchar header: token too long"), "{err}");
    }

    /// `TestToUnicodeBFCharBlocks`: every mapping is kept across block boundaries.
    #[test]
    fn bf_char_blocks() {
        for n in [0u16, 1, 99, 100, 101, 199, 200, 201, 250, 300] {
            let mut font = TTFLight::default();
            let mut used = BTreeSet::new();
            let mut want = Vec::new();
            for i in 0..n {
                let gid = 2 * i + 3;
                let mut u = 0x40 + u32::from(i);
                let mut dst = format!("{u:04X}");
                if i == n - 1 {
                    (u, dst) = (0x1f600, "D83DDE00".into());
                }
                font.to_unicode.insert(gid, u);
                used.insert(gid);
                want.push(format!("<{gid:04X}> <{dst}>"));
            }
            // An unused glyph of the font is not in the CMap.
            font.to_unicode.insert(65535, 0x3000);
            let mut b = Vec::new();
            bf(&mut b, &font, &used);
            let text = String::from_utf8(b).unwrap();
            let mappings: Vec<&str> = text.lines().filter(|l| l.starts_with('<')).collect();
            assert_eq!(mappings, want, "{n}");
            let blocks = text.lines().filter(|l| l.ends_with("beginbfchar")).count();
            assert_eq!(blocks, usize::from(n.div_ceil(100).max(1)), "{n}");
            let cmap = String::from_utf8(to_unicode_cmap(&font, &used)).unwrap();
            assert_eq!(parse(&cmap), Ok(used.into_iter().collect()), "{n}");
        }
    }
}
