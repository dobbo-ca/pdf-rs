//! `norm.NFC.String` of golang.org/x/text/unicode/norm v0.43.0 (`normalize.go`, `composition.go`,
//! `forminfo.go`, `input.go` and `trie.go`), on the bytes of a Go string: bytes that are no UTF-8
//! are kept, as Go keeps them. Only what `String` reaches for NFC is ported.
//!
//! Copyright 2011 The Go Authors. All rights reserved. Use of this source code is governed by a
//! BSD-style license (NOTICE).
//!
//! The reorder buffer is a `Vec` of runes, each with its own bytes (Go: a fixed array of 32 and a
//! byte buffer beside it). The stream-safe rule bounds it, as in Go. The output is at most a few
//! times the input, which the caller bounds; Go has no cancel point here.

use super::nfc_tables::{
    DECOMPS, FIRST_CCC, FIRST_LEADING_CCC, FIRST_STARTER_WITH_NLEAD, INDEX, RECOMP, SPARSE_OFFSET,
    SPARSE_VALUES, VALUES,
};
use std::borrow::Cow;

/// `maxNonStarters`.
const MAX_NON_STARTERS: u8 = 30;
/// `GraphemeJoiner`, U+034F.
const GRAPHEME_JOINER: &[u8] = "\u{34f}".as_bytes();
/// The blocks of the trie before this one are dense.
const DENSE_BLOCKS: usize = 46;

const HANGUL_BASE: u32 = 0xAC00;
const JAMO_L_BASE: u32 = 0x1100;
const JAMO_L_END: u32 = 0x1113;
const JAMO_V_BASE: u32 = 0x1161;
const JAMO_V_END: u32 = 0x1176;
const JAMO_T_BASE: u32 = 0x11A7;
const JAMO_T_END: u32 = 0x11C3;
const JAMO_T_COUNT: u32 = 28;
const JAMO_V_COUNT: u32 = 21;
const JAMO_VT_COUNT: u32 = JAMO_V_COUNT * JAMO_T_COUNT;
const HANGUL_END: u32 = HANGUL_BASE + 19 * JAMO_VT_COUNT;

fn decomp(i: usize) -> u8 {
    DECOMPS.get(i).copied().unwrap_or(0)
}

/// The number of bytes of the decomposition behind the header byte `h`.
fn decomp_len(h: u8) -> usize {
    match h & 0x1F {
        31 => 33,
        n => usize::from(n),
    }
}

fn index(i: usize) -> usize {
    usize::from(INDEX.get(i).copied().unwrap_or(0))
}

/// `nfcTrie.lookupValue`, with `sparseBlocks.lookup`.
fn lookup_value(n: usize, b: u8) -> u16 {
    if n < DENSE_BLOCKS {
        return VALUES.get((n << 6) + usize::from(b)).copied().unwrap_or(0);
    }
    let offset = SPARSE_OFFSET.get(n - DENSE_BLOCKS).copied().unwrap_or(0);
    let offset = usize::from(offset);
    let Some(&(stride, ranges, _)) = SPARSE_VALUES.get(offset) else {
        return 0;
    };
    let mut lo = offset + 1;
    let mut hi = lo + usize::from(ranges);
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        let Some(&(value, first, last)) = SPARSE_VALUES.get(m) else {
            return 0;
        };
        if (first..=last).contains(&b) {
            let step = u16::from(b - first).wrapping_mul(stride);
            return value.wrapping_add(step);
        }
        if b < first {
            hi = m;
        } else {
            lo = m + 1;
        }
    }
    0
}

/// `nfcTrie.lookup`: the value of the first rune of `s` and its width; 0 if `s` ends inside it.
fn lookup(s: &[u8]) -> (u16, usize) {
    let Some(&c0) = s.first() else {
        return (0, 0);
    };
    let width = match c0 {
        0..0x80 => return (VALUES.get(usize::from(c0)).copied().unwrap_or(0), 1),
        0x80..0xC2 | 0xF8.. => return (0, 1),
        0xC2..0xE0 => 2,
        0xE0..0xF0 => 3,
        0xF0..0xF8 => 4,
    };
    let Some(s) = s.get(..width) else {
        return (0, 0);
    };
    let mut block = index(usize::from(c0));
    let mut value = 0;
    for (i, &c) in s.iter().enumerate().skip(1) {
        if !(0x80..0xC0).contains(&c) {
            return (0, i);
        }
        if i + 1 < width {
            block = index((block << 6) + usize::from(c));
        } else {
            value = lookup_value(block, c);
        }
    }
    (value, width)
}

/// `Properties`. `flags` is the quick check data (`qcInfo`), 0x80 for an invalid rune.
#[derive(Debug, Clone, Copy, Default)]
struct Properties {
    size: u8,
    ccc: u8,
    n_lead: u8,
    flags: u8,
    index: u16,
}

impl Properties {
    fn is_invalid(self) -> bool {
        self.flags == 0x80
    }

    fn is_yes_c(self) -> bool {
        self.flags & 0x10 == 0
    }

    fn combines_backward(self) -> bool {
        self.flags & 0x8 != 0
    }

    fn has_decomposition(self) -> bool {
        self.flags & 0x4 != 0
    }

    fn boundary_before(self) -> bool {
        self.ccc == 0 && !self.combines_backward()
    }

    fn n_trailing(self) -> u8 {
        self.flags & 0x03
    }

    /// `Decomposition`.
    fn decomposition(self) -> &'static [u8] {
        let i = usize::from(self.index);
        if i == 0 {
            return &[];
        }
        let n = decomp_len(decomp(i));
        DECOMPS.get(i + 1..i + 1 + n).unwrap_or_default()
    }
}

/// `compInfo` of the first rune of `s`.
fn info(s: &[u8]) -> Properties {
    let (v, width) = lookup(s);
    let size = width as u8;
    if size == 0 {
        return Properties {
            size: 1,
            flags: 0x80,
            ..Properties::default()
        };
    }
    let mut p = Properties {
        size,
        ..Properties::default()
    };
    if v == 0 {
        return p;
    }
    if v >= 0x8000 {
        p.ccc = v as u8;
        p.flags = (v >> 8) as u8 & 0x3f;
        if p.ccc > 0 || p.combines_backward() {
            p.n_lead = p.flags & 0x3;
        }
        return p;
    }
    // It has a decomposition.
    let mut at = usize::from(v);
    let h = decomp(at);
    p.flags = ((h & 0xE0) >> 2) | 0x4;
    p.index = v;
    if v >= FIRST_CCC {
        at += decomp_len(h) + 1;
        let c = decomp(at);
        p.flags |= c & 0x3;
        if at >= usize::from(FIRST_LEADING_CCC) {
            p.n_lead = c & 0x3;
            if at >= usize::from(FIRST_STARTER_WITH_NLEAD) {
                p.flags &= 0x03;
                p.index = 0;
                return p;
            }
            p.ccc = decomp(at + 1);
        }
    }
    p
}

/// What `streamSafe.next` says of a rune.
enum SsState {
    Success,
    Starter,
    Overflow,
}

/// `streamSafe`: the number of non-starters in a row.
#[derive(Default)]
struct StreamSafe(u8);

impl StreamSafe {
    fn next(&mut self, p: Properties) -> SsState {
        let n = p.n_lead;
        self.0 = self.0.saturating_add(n);
        if self.0 > MAX_NON_STARTERS {
            self.0 = 0;
            return SsState::Overflow;
        }
        if n == 0 {
            self.0 = p.n_trailing();
            return SsState::Starter;
        }
        SsState::Success
    }
}

/// The first rune of `s`, `None` if `s` does not start with UTF-8.
fn first_char(s: &[u8]) -> Option<char> {
    let head = s.get(..s.len().min(4))?;
    head.utf8_chunks().next()?.valid().chars().next()
}

/// `formInfo.quickSpan` with `atEOF`: the end of the prefix of `s[i..]` that is in NFC, and
/// whether that is all of it.
fn quick_span(s: &[u8], mut i: usize) -> (usize, bool) {
    let n = s.len();
    let mut last_cc = 0;
    let mut ss = StreamSafe::default();
    let mut last_start = i;
    while i < n {
        let ascii = s.iter().skip(i).take_while(|b| b.is_ascii()).count();
        if ascii > 0 {
            i += ascii;
            last_start = i - 1;
            last_cc = 0;
            ss = StreamSafe::default();
            continue;
        }
        let p = info(s.get(i..).unwrap_or_default());
        if p.is_invalid() {
            return (n, true);
        }
        match ss.next(p) {
            SsState::Starter => last_start = i,
            SsState::Overflow => return (last_start, false),
            SsState::Success if last_cc > p.ccc => return (last_start, false),
            SsState::Success => {}
        }
        if !p.is_yes_c() {
            break;
        }
        last_cc = p.ccc;
        i += usize::from(p.size);
    }
    if i == n {
        (n, true)
    } else {
        (last_start, false)
    }
}

/// One rune of the reorder buffer.
#[derive(Clone, Copy)]
struct Rune {
    info: Properties,
    bytes: [u8; 4],
}

impl Rune {
    fn new(info: Properties, s: &[u8]) -> Rune {
        let mut bytes = [0; 4];
        for (to, from) in bytes.iter_mut().zip(s.iter().take(info.size.into())) {
            *to = *from;
        }
        Rune { info, bytes }
    }

    /// A rune that composition or the Hangul decomposition made: no properties but its size.
    fn of(c: u32) -> Rune {
        let c = char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER);
        let mut bytes = [0; 4];
        let size = c.encode_utf8(&mut bytes).len() as u8;
        let info = Properties {
            size,
            ..Properties::default()
        };
        Rune { info, bytes }
    }

    fn bytes(&self) -> &[u8] {
        let n = usize::from(self.info.size);
        self.bytes.get(..n).unwrap_or_default()
    }

    fn value(&self) -> u32 {
        first_char(self.bytes()).map_or(0xFFFD, u32::from)
    }
}

/// `combine`: the composite of `a` and `b`.
fn combine(a: u32, b: u32) -> Option<u32> {
    let i = RECOMP.binary_search_by_key(&(a, b), |e| (e.0, e.1)).ok()?;
    RECOMP.get(i).map(|e| e.2)
}

/// `reorderBuffer`, for NFC.
#[derive(Default)]
struct ReorderBuffer {
    runes: Vec<Rune>,
    ss: StreamSafe,
    out: Vec<u8>,
}

impl ReorderBuffer {
    /// `insertOrdered`: by canonical combining class.
    fn insert_ordered(&mut self, rune: Rune) {
        let cc = rune.info.ccc;
        let mut n = self.runes.len();
        if cc > 0 {
            let later = self.runes.iter().rev();
            n -= later.take_while(|r| r.info.ccc > cc).count();
        }
        self.runes.insert(n, rune);
    }

    /// `doFlush` with `appendFlush`.
    fn flush(&mut self) {
        self.compose();
        for r in &self.runes {
            self.out.extend_from_slice(r.bytes());
        }
        self.runes.clear();
    }

    /// `insertDecomposed`.
    fn insert_decomposed(&mut self, mut dcomp: &[u8]) {
        while !dcomp.is_empty() {
            let p = info(dcomp);
            if p.boundary_before() && !self.runes.is_empty() {
                self.flush();
            }
            self.insert_ordered(Rune::new(p, dcomp));
            dcomp = dcomp.get(usize::from(p.size)..).unwrap_or_default();
        }
    }

    /// `insertFlush` of the rune that `s` starts with.
    fn insert(&mut self, s: &[u8], p: Properties) {
        let hangul = first_char(s).map(u32::from);
        if let Some(c) = hangul.filter(|c| (HANGUL_BASE..HANGUL_END).contains(c)) {
            self.decompose_hangul(c);
        } else if p.has_decomposition() {
            self.insert_decomposed(p.decomposition());
        } else {
            self.insert_ordered(Rune::new(p, s));
        }
    }

    /// `decomposeHangul`.
    fn decompose_hangul(&mut self, c: u32) {
        let c = c - HANGUL_BASE;
        let (lv, t) = (c / JAMO_T_COUNT, c % JAMO_T_COUNT);
        self.runes.push(Rune::of(JAMO_L_BASE + lv / JAMO_V_COUNT));
        self.runes.push(Rune::of(JAMO_V_BASE + lv % JAMO_V_COUNT));
        if t != 0 {
            self.runes.push(Rune::of(JAMO_T_BASE + t));
        }
    }

    /// `combineHangul`, from rune `i` on, with `k` runes kept.
    fn combine_hangul(&mut self, mut s: usize, i: usize, mut k: usize) {
        for i in i..self.runes.len() {
            let (Some(&before), Some(&c)) = (self.runes.get(k - 1), self.runes.get(i)) else {
                return;
            };
            let (ccc_b, ccc_c) = (before.info.ccc, c.info.ccc);
            if ccc_b == 0 {
                s = k - 1;
            }
            if s != k - 1 && ccc_b >= ccc_c {
                // Blocked.
                self.keep(k, i);
                k += 1;
                continue;
            }
            let l = self.runes.get(s).map_or(0, Rune::value);
            let v = c.value();
            let syllable = (HANGUL_BASE..HANGUL_END).contains(&l)
                && (l - HANGUL_BASE).is_multiple_of(JAMO_T_COUNT);
            let composite = if (JAMO_L_BASE..JAMO_L_END).contains(&l)
                && (JAMO_V_BASE..JAMO_V_END).contains(&v)
            {
                let lv = (l - JAMO_L_BASE) * JAMO_VT_COUNT;
                Some(HANGUL_BASE + lv + (v - JAMO_V_BASE) * JAMO_T_COUNT)
            } else if syllable && JAMO_T_BASE < v && v < JAMO_T_END {
                Some(l + v - JAMO_T_BASE)
            } else if c.info.combines_backward() {
                combine(l, v)
            } else {
                None
            };
            match composite {
                Some(r) => self.assign(s, r),
                None => {
                    self.keep(k, i);
                    k += 1;
                }
            }
        }
        self.runes.truncate(k);
    }

    /// Moves rune `i` to `k`.
    fn keep(&mut self, k: usize, i: usize) {
        if let Some(&r) = self.runes.get(i)
            && let Some(to) = self.runes.get_mut(k)
        {
            *to = r;
        }
    }

    /// `assignRune`.
    fn assign(&mut self, at: usize, c: u32) {
        if let Some(r) = self.runes.get_mut(at) {
            *r = Rune::of(c);
        }
    }

    /// `compose`: the runes of one segment.
    fn compose(&mut self) {
        let mut k = 1;
        let mut s = 0;
        for i in 1..self.runes.len() {
            let (Some(&before), Some(&c)) = (self.runes.get(k - 1), self.runes.get(i)) else {
                return;
            };
            // `isJamoVT`.
            if matches!(c.bytes(), [0xE1, b, ..] if b & 0xFC == 0x84) {
                self.combine_hangul(s, i, k);
                return;
            }
            let ccc_b = before.info.ccc;
            let mut blocked = false;
            if ccc_b == 0 {
                s = k - 1;
            } else {
                blocked = s != k - 1 && ccc_b >= c.info.ccc;
            }
            if c.info.combines_backward() && !blocked {
                let starter = self.runes.get(s).map_or(0, Rune::value);
                if let Some(r) = combine(starter, c.value()) {
                    self.assign(s, r);
                    continue;
                }
            }
            self.keep(k, i);
            k += 1;
        }
        self.runes.truncate(k);
    }

    /// `decomposeSegment` with `atEOF`: takes the segment of `s` at `sp`, returns its end.
    fn decompose_segment(&mut self, s: &[u8], mut sp: usize) -> usize {
        let mut rest = s.get(sp..).unwrap_or_default();
        let mut p = info(rest);
        if p.is_invalid() {
            // Go skips the byte without writing it; `quick_span` never stops at one.
            return sp + 1;
        }
        // Go also ends here if the buffer holds runes; every call flushes it.
        if matches!(self.ss.next(p), SsState::Overflow) {
            self.insert_cgj();
            self.flush();
            return sp;
        }
        loop {
            self.insert(rest, p);
            sp += usize::from(p.size);
            if sp >= s.len() {
                break;
            }
            rest = s.get(sp..).unwrap_or_default();
            p = info(rest);
            if p.is_invalid() {
                break;
            }
            match self.ss.next(p) {
                SsState::Starter => break,
                SsState::Overflow => {
                    self.insert_cgj();
                    break;
                }
                SsState::Success => {}
            }
        }
        self.flush();
        sp
    }

    /// `insertCGJ`.
    fn insert_cgj(&mut self) {
        let p = Properties {
            size: GRAPHEME_JOINER.len() as u8,
            ..Properties::default()
        };
        self.insert_ordered(Rune::new(p, GRAPHEME_JOINER));
    }
}

/// `norm.NFC.String`.
pub(super) fn nfc(s: &[u8]) -> Cow<'_, [u8]> {
    let (n, ok) = quick_span(s, 0);
    if ok {
        return Cow::Borrowed(s);
    }
    let mut rb = ReorderBuffer {
        out: s.get(..n).unwrap_or_default().to_vec(),
        ..ReorderBuffer::default()
    };
    // `doAppendInner`.
    let mut p = n;
    while p < s.len() {
        p = rb.decompose_segment(s, p);
        // `appendQuick`.
        if p < s.len() {
            let (end, _) = quick_span(s, p);
            rb.out.extend_from_slice(s.get(p..end).unwrap_or_default());
            p = end;
        }
    }
    Cow::Owned(rb.out)
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;

    fn check(s: &str, want: &str) {
        let got = nfc(s.as_bytes());
        assert_eq!(String::from_utf8_lossy(&got), want, "{s:?}");
    }

    /// Every pair of the recomposition table composes, and every composite stays as it is.
    #[test]
    fn every_recomposition() {
        let ch = |c: u32| char::from_u32(c).unwrap();
        assert!(RECOMP.windows(2).all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1)));
        for &(a, b, c) in RECOMP.iter() {
            let composite = ch(c).to_string();
            check(&composite, &composite);
            check(&String::from_iter([ch(a), ch(b)]), &composite);
        }
    }

    #[test]
    fn composition_order_and_exclusions() {
        check("abc \u{5d0}\u{627}", "abc \u{5d0}\u{627}");
        check("e\u{301}x", "\u{e9}x");
        // Canonical order: the cedilla (class 202) before the acute (230).
        check("c\u{301}\u{327}", "\u{1e09}");
        check("x\u{301}\u{327}", "x\u{327}\u{301}");
        check("\u{627}\u{653}", "\u{622}");
        // A singleton, and two composition exclusions.
        check("\u{212b}", "\u{c5}");
        check("\u{958}", "\u{915}\u{93c}");
        check("\u{fb1d}", "\u{5d9}\u{5b4}");
        // A blocked mark.
        check("a\u{305}\u{301}", "a\u{305}\u{301}");
    }

    #[test]
    fn hangul() {
        check("\u{1100}\u{1161}", "\u{ac00}");
        check("\u{1100}\u{1161}\u{11a8}", "\u{ac01}");
        check("\u{ac00}\u{11a8}", "\u{ac01}");
        check("\u{ac01}", "\u{ac01}");
        check("\u{1100}a\u{1161}", "\u{1100}a\u{1161}");
    }

    /// The stream-safe rule: a combining grapheme joiner after 30 non-starters.
    #[test]
    fn long_runs_of_marks_get_a_joiner() {
        let marks = |n: usize| "\u{301}".repeat(n);
        check(&format!("a{}", marks(31)), &format!("\u{e1}{}\u{34f}{}", marks(29), marks(1)));
    }

    /// Bytes that are no UTF-8 are kept.
    #[test]
    fn invalid_bytes() {
        assert_eq!(&*nfc(b"e\xcc\x81\xffe\xcc\x81"), b"\xc3\xa9\xff\xc3\xa9");
        assert_eq!(&*nfc(b"e\xcc\x81\xe1"), b"\xc3\xa9\xe1");
        assert_eq!(&*nfc(b"\x80\xcc"), b"\x80\xcc");
    }
}
