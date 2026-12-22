//! Text preparation, word wrapping and line metrics of form fill (Go: model/text.go
//! `DecodeUTF8ToByte`, `PrepBytes` and `WordWrapFloat` with their helpers, types/string.go
//! `Reverse`, primitives/font.go).

use crate::error::Error;
use crate::font::repository::{
    bounding_box, glyph_ids, go_runes, is_core_font, is_user_font, text_width, user_space_units,
};
use crate::model::XRefTable;
use crate::object::string::escape;
use crate::write::check;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

/// The most bytes of one text that is prepared or wrapped (Go has no cap). It bounds the
/// allocations here and the worst case of wrapping, which is quadratic.
const MAX_TEXT_BYTES: usize = 1 << 20;
/// The ledger charge of a font in `used_gids`, its name excluded.
pub(crate) const USED_FONT_BYTES: u64 = 64;
/// The ledger charge of a glyph in `used_gids`.
pub(crate) const USED_GID_BYTES: u64 = 8;

fn check_len(s: &[u8]) -> Result<(), Error> {
    if s.len() > MAX_TEXT_BYTES {
        return Err(Error::Corrupt(format!(
            "text of {} bytes exceeds {MAX_TEXT_BYTES}",
            s.len()
        )));
    }
    Ok(())
}

/// `unicodeToCP1252`.
fn cp1252(c: char) -> Option<u8> {
    Some(match c {
        '\u{20AC}' => 128,
        '\u{201A}' => 130,
        '\u{0192}' => 131,
        '\u{201E}' => 132,
        '\u{2026}' => 133,
        '\u{2020}' => 134,
        '\u{2021}' => 135,
        '\u{02C6}' => 136,
        '\u{2030}' => 137,
        '\u{0160}' => 138,
        '\u{2039}' => 139,
        '\u{0152}' => 140,
        '\u{017D}' => 142,
        '\u{2018}' => 145,
        '\u{2019}' => 146,
        '\u{201C}' => 147,
        '\u{201D}' => 148,
        '\u{2022}' => 149,
        '\u{2013}' => 150,
        '\u{2014}' => 151,
        '\u{02DC}' => 152,
        '\u{2122}' => 153,
        '\u{0161}' => 154,
        '\u{203A}' => 155,
        '\u{0153}' => 156,
        '\u{017E}' => 158,
        '\u{0178}' => 159,
        _ => return None,
    })
}

/// `DecodeUTF8ToByte`: WinAnsi codes; a rune without one is a space.
pub fn decode_utf8_to_byte(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| u8::try_from(c).ok().or_else(|| cp1252(c)).unwrap_or(b' '))
        .collect()
}

/// `types.Reverse` without its NFC pass: only characters that NFC leaves unchanged are accepted.
fn reverse(s: &str) -> Result<String, Error> {
    let stable = |c: char| {
        matches!(
            c,
            '\0'..='\u{7f}'
                | '\u{c0}'..='\u{d6}'
                | '\u{d8}'..='\u{f6}'
                | '\u{f8}'..='\u{ff}'
                | '\u{5d0}'..='\u{5ea}'
                | '\u{621}'..='\u{64a}'
                | '\u{660}'..='\u{669}'
        )
    };
    if !s.chars().all(stable) {
        return Err(Error::UnsupportedResource.context("reverse right-to-left text"));
    }
    Ok(s.chars().rev().collect())
}

/// `prepareEmbeddedUserFontBytes`: the glyph IDs of `s`, recorded in `x.used_gids`.
fn prepare_embedded(
    x: &mut XRefTable,
    s: &[u8],
    font_name: &str,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, Error> {
    let key = font_name.as_bytes();
    if !x.used_gids.contains_key(key) {
        x.held.grow_by(USED_FONT_BYTES + key.len() as u64)?;
        x.used_gids.insert(key.to_vec(), BTreeSet::new());
    }
    let Some(gids) = glyph_ids(s, font_name, cancel)? else {
        return Err(Error::Corrupt(format!(
            "font {font_name}: metrics not found: unknown font"
        )));
    };
    let used = x.used_gids.entry(key.to_vec()).or_default();
    let mut bb = Vec::new();
    bb.try_reserve_exact(2 * gids.len())?;
    for gid in gids {
        check(cancel)?;
        bb.extend_from_slice(&gid.to_be_bytes());
        if !used.contains(&gid) {
            x.held.grow_by(USED_GID_BYTES)?;
            used.insert(gid);
        }
    }
    Ok(bb)
}

/// `PrepBytes`: the escaped body of a string literal that shows `s` in `font_name`. A core font
/// takes `s` as it is; a user font takes glyph IDs (`embed`) or UTF-16 code units.
pub fn prep_bytes(
    x: &mut XRefTable,
    s: &[u8],
    font_name: &str,
    embed: bool,
    rtl: bool,
    fill_font: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, Error> {
    check(cancel)?;
    check_len(s)?;
    if font_name.trim().is_empty() {
        return Err(Error::Corrupt(
            "prepare text bytes: missing font name".into(),
        ));
    }
    let user_font = is_user_font(font_name, cancel)?;
    if !user_font && !is_core_font(font_name) {
        return Err(Error::Corrupt(format!(
            "font {font_name}: prepare text bytes: unknown font"
        )));
    }
    if !user_font || (fill_font && embed) {
        return Ok(escape(s));
    }
    let reversed;
    let mut s = s;
    if rtl {
        reversed = reverse(&go_runes(s).collect::<String>())?;
        s = reversed.as_bytes();
    }
    let bb = if embed {
        prepare_embedded(x, s, font_name, cancel)?
    } else {
        // `encodeUserFontRunes`.
        go_runes(s)
            .flat_map(|r| (u32::from(r) as u16).to_be_bytes())
            .collect()
    };
    Ok(escape(&bb))
}

/// `coreFontTextForWidth`: WinAnsi codes if the core font can show all of `s`.
fn core_font_text_for_width(s: &str, font_name: &str) -> Vec<u8> {
    let win_ansi = |c: char| u8::try_from(c).is_ok() || cp1252(c).is_some();
    if is_core_font(font_name) && s.chars().all(win_ansi) {
        return decode_utf8_to_byte(s);
    }
    s.as_bytes().to_vec()
}

fn is_cjk_text_char(r: char) -> bool {
    matches!(
        r,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{20000}'..='\u{2A6DF}'
            | '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{1100}'..='\u{11FF}'
    )
}

fn is_cjk_punctuation_char(r: char) -> bool {
    matches!(r, '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')
}

/// A line break is allowed immediately after `r`.
fn can_break_after_char(r: char) -> bool {
    is_cjk_text_char(r) || (is_cjk_punctuation_char(r) && !is_opening_punct(r))
}

/// A line break is allowed immediately before `r`.
fn can_break_before_char(r: char) -> bool {
    is_cjk_text_char(r) || (is_cjk_punctuation_char(r) && !is_closing_punct(r))
}

#[rustfmt::skip]
fn is_opening_punct(r: char) -> bool {
    matches!(
        u32::from(r),
        0x3008 | 0x300A | 0x300C | 0x300E | 0x3010 | 0x3014 | 0x3016 | 0x3018 | 0x301A | 0x301D
            | 0xFF02 | 0xFF07 | 0xFF08 | 0xFF3B | 0xFF40 | 0xFF5B | 0x2018 | 0x201A | 0x201C
            | 0x201E | 0x2039 | 0x00AB
    )
}

#[rustfmt::skip]
fn is_closing_punct(r: char) -> bool {
    matches!(
        u32::from(r),
        0x3001 | 0x3002 | 0x3009 | 0x300B | 0x300D | 0x300F | 0x3011 | 0x3015 | 0x3017 | 0x3019
            | 0x301B | 0x301E | 0x301F | 0xFF01 | 0xFF02 | 0xFF07 | 0xFF09 | 0xFF0C | 0xFF0E
            | 0xFF1A | 0xFF1B | 0xFF1F | 0xFF3D | 0xFF5D | 0x2013 | 0x2014 | 0x2019 | 0x201D
            | 0x2026 | 0x203A | 0x00BB | 0x0022 | 0x0027
    )
}

enum WrapState {
    BeginLine,
    InWord,
    LeadingSpace,
    InSpace,
}

/// The state of `wrap`: the lines so far, and the line, space and word being built.
struct Wrapper<'a> {
    font_name: &'a str,
    font_size: f64,
    max_width: f64,
    cancel: &'a AtomicBool,
    lines: Vec<String>,
    line: String,
    space: String,
    word: String,
}

impl Wrapper<'_> {
    fn candidate(&self) -> String {
        [self.line.as_str(), &self.space, &self.word].concat()
    }

    /// `textFits`.
    fn fits(&self, s: &str) -> Result<bool, Error> {
        let s = core_font_text_for_width(s, self.font_name);
        let width = text_width(&s, self.font_name, self.font_size, self.cancel)
            .map_err(|e| e.context(format!("font {}: wrap candidate", self.font_name)))?;
        Ok(width < self.max_width)
    }

    /// `cjkTextWidth` against the maximum: the whole font size, and the UTF-8 bytes as they are.
    fn cjk_fits(&self, s: &str) -> Result<bool, Error> {
        let size = self.font_size.trunc();
        let width = text_width(s.as_bytes(), self.font_name, size, self.cancel)
            .map_err(|e| e.context(format!("font {}: measure CJK wrap text", self.font_name)))?;
        Ok(width <= self.max_width)
    }

    /// `wrapLine`: the end of an input line that ends in a word.
    fn end_line(&mut self) -> Result<(), Error> {
        let candidate = self.candidate();
        if self.fits(&candidate)? {
            self.lines.push(candidate);
            return Ok(());
        }
        if !self.line.is_empty() {
            self.lines.push(std::mem::take(&mut self.line));
        }
        self.lines.push(std::mem::take(&mut self.word));
        Ok(())
    }

    /// `wrapWord`: the first space `next` after a word.
    fn end_word(&mut self, next: char) -> Result<(), Error> {
        let candidate = self.candidate();
        if self.fits(&candidate)? {
            self.line = candidate;
            self.space = next.to_string();
        } else if !self.line.is_empty() {
            let word = self.word.clone();
            self.lines.push(std::mem::replace(&mut self.line, word));
            // Go keeps the old space and drops `next`.
        } else {
            self.lines.push(self.word.clone());
            self.space.clear();
        }
        Ok(())
    }

    /// `wrapCJKRune`: `r` may start a new line.
    fn cjk_rune(&mut self, r: char) -> Result<(), Error> {
        let mut candidate = self.candidate();
        candidate.push(r);
        let mut fits = self.cjk_fits(&candidate)?;
        if !fits {
            candidate = self.word.clone();
            candidate.push(r);
            fits = self.cjk_fits(&candidate)?;
        }
        if fits {
            self.word.push(r);
            return Ok(());
        }
        // Go also measures the word here, but both of its branches append it unchanged.
        if !self.line.is_empty() {
            self.lines.push(std::mem::take(&mut self.line));
        }
        self.lines
            .push(std::mem::replace(&mut self.word, r.to_string()));
        self.space.clear();
        Ok(())
    }

    /// The body of `wrap` for one input line. As in Go, a line that ends in a space loses what
    /// is not yet in `lines`.
    fn wrap_line(&mut self, s: &str) -> Result<(), Error> {
        self.line.clear();
        self.space.clear();
        self.word.clear();
        let mut state = WrapState::BeginLine;
        for c in s.chars() {
            let space = c.is_whitespace();
            match state {
                WrapState::BeginLine if space => {
                    self.line.push(c);
                    state = WrapState::LeadingSpace;
                }
                WrapState::LeadingSpace if space => self.line.push(c),
                WrapState::InSpace if space => self.space.push(c),
                WrapState::BeginLine | WrapState::LeadingSpace | WrapState::InSpace => {
                    self.word = c.to_string();
                    state = WrapState::InWord;
                }
                WrapState::InWord if space => {
                    self.end_word(c)?;
                    state = WrapState::InSpace;
                }
                WrapState::InWord => {
                    let last = self.word.chars().next_back();
                    if last.is_some_and(can_break_after_char) && can_break_before_char(c) {
                        self.cjk_rune(c)?;
                    } else {
                        self.word.push(c);
                    }
                }
            }
        }
        if matches!(state, WrapState::InWord) {
            self.end_line()?;
        }
        Ok(())
    }
}

/// `WordWrapFloat`: `s` wrapped at white space, and between CJK characters, to lines narrower
/// than `max_width` user space units. A literal `\n` in `s` is a line break.
pub fn word_wrap(
    s: &str,
    font_name: &str,
    font_size: f64,
    max_width: f64,
    cancel: &AtomicBool,
) -> Result<Vec<String>, Error> {
    check(cancel)?;
    check_len(s.as_bytes())?;
    if s.is_empty() || max_width <= 0.0 {
        return Ok(vec![s.to_string()]);
    }
    let mut w = Wrapper {
        font_name,
        font_size,
        max_width,
        cancel,
        lines: Vec::new(),
        line: String::new(),
        space: String::new(),
        word: String::new(),
    };
    // `SplitMultilineStr`: Go's patched `FieldsFunc` is `split_terminator`.
    let text = s.replace("\\n", "\n");
    for (i, line) in text.split_terminator('\n').enumerate() {
        check(cancel)?;
        w.wrap_line(line)
            .map_err(|e| e.context(format!("line {}", i + 1)))?;
    }
    if w.lines.is_empty() {
        w.lines.push(String::new());
    }
    Ok(w.lines)
}

/// `formatFontSize`: the shortest decimal that reads back as `size`.
pub fn format_font_size(size: f64) -> String {
    size.to_string()
}

/// `fontLineMetrics`: the line height and the descent at `font_size`.
pub fn font_line_metrics(
    font_name: &str,
    font_size: f64,
    cancel: &AtomicBool,
) -> Result<(f64, f64), Error> {
    let bb = bounding_box(font_name, cancel)
        .map_err(|e| e.context(format!("font {font_name}: bounding box")))?;
    let line_height = user_space_units(bb.height(), font_size);
    Ok((line_height, user_space_units(-bb.ll.y, font_size)))
}

/// `fontSizeForLineHeight`, to two decimals.
pub fn font_size_for_line_height(
    font_name: &str,
    line_height: f64,
    cancel: &AtomicBool,
) -> Result<f64, Error> {
    let bb = bounding_box(font_name, cancel)
        .map_err(|e| e.context(format!("font {font_name}: bounding box")))?;
    if bb.height() == 0.0 {
        return Err(Error::Corrupt(format!(
            "font {font_name}: empty bounding box"
        )));
    }
    Ok((line_height / (bb.height() / 1000.0) * 100.0).round() / 100.0)
}

/// `alignedFieldTextX`. `align` is Go's `HAlignment`, as `/Q`: 1 centre, 2 right, else left.
pub fn aligned_field_text_x(align: i64, width: f64, text_width: f64, border_width: f64) -> f64 {
    match align {
        1 => width / 2.0 - text_width / 2.0,
        2 => width - text_width - 2.0,
        _ if border_width == 0.0 => 2.0,
        _ => 2.0 * border_width,
    }
}

/// `model/text_test.go` (the `PrepBytes` and wrapping cases) and `text_cjk_test.go`.
#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    use crate::config::Config;

    static GO: AtomicBool = AtomicBool::new(false);
    const ROBOTO: &str = "Roboto-Regular";

    fn wrap(s: &str, font_name: &str, size: f64, max_width: f64) -> Vec<String> {
        word_wrap(s, font_name, size, max_width, &GO).unwrap()
    }

    fn prep(x: &mut XRefTable, s: &str, font_name: &str, embed: bool) -> Result<Vec<u8>, Error> {
        prep_bytes(x, s.as_bytes(), font_name, embed, false, false, &GO)
    }

    /// `TestPrepBytesPropagatesFontErrors`.
    #[test]
    fn prep_bytes_font_errors_and_used_gids() {
        let mut x = XRefTable::new(Config::default());
        let err = prep(&mut x, "text", " ", false).unwrap_err();
        assert!(err.to_string().ends_with("missing font name"), "{err}");
        let err = prep(&mut x, "text", "Missing", false).unwrap_err();
        assert!(err.to_string().ends_with("unknown font"), "{err}");

        let gids = glyph_ids(b"ABA", ROBOTO, &GO).unwrap().unwrap();
        let bytes: Vec<u8> = gids.iter().flat_map(|g| g.to_be_bytes()).collect();
        assert_eq!(prep(&mut x, "ABA", ROBOTO, true), Ok(escape(&bytes)));
        let used = x.used_gids.get(ROBOTO.as_bytes()).unwrap();
        assert_eq!(used.len(), 2);
        assert!(gids.iter().all(|g| used.contains(g)));
    }

    #[test]
    fn prep_bytes_variants() {
        let mut x = XRefTable::new(Config::default());
        assert_eq!(prep(&mut x, "a(b)", "Helvetica", true), Ok(b"a\\(b\\)".to_vec()));
        assert_eq!(prep(&mut x, "AB", ROBOTO, false), Ok(b"\0A\0B".to_vec()));
        let s = b"AB";
        let rtl = prep_bytes(&mut x, s, ROBOTO, false, true, false, &GO);
        assert_eq!(rtl, Ok(b"\0B\0A".to_vec()));
        let fill = prep_bytes(&mut x, s, ROBOTO, true, true, true, &GO);
        assert_eq!(fill, Ok(s.to_vec()));
        assert!(x.used_gids.is_empty());
        let long = vec![b'a'; MAX_TEXT_BYTES + 1];
        assert!(prep_bytes(&mut x, &long, "Helvetica", false, false, false, &GO).is_err());
    }

    #[test]
    fn reverse_accepts_only_nfc_stable_characters() {
        assert_eq!(reverse("ab\u{e9}\u{5d0}\u{627}\u{661}").unwrap(), "\u{661}\u{627}\u{5d0}\u{e9}ba");
        for s in ["e\u{301}", "\u{627}\u{653}", "\u{d7}", "\u{4e00}", "\u{fb1d}"] {
            let err = reverse(s).unwrap_err();
            assert_eq!(err.root(), &Error::UnsupportedResource, "{s}");
        }
    }

    #[test]
    fn win_ansi_codes() {
        assert_eq!(decode_utf8_to_byte("A\u{e9}\u{20ac}\u{178}\u{4e00}"), b"A\xe9\x80\x9f ");
    }

    /// `TestWordWrapCoreFontUsesWinAnsiWidths`.
    #[test]
    fn word_wrap_measures_win_ansi() {
        let text = "Sch\u{f6}ne Gr\u{fc}\u{df}e";
        let encoded = decode_utf8_to_byte(text);
        let narrow = text_width(&encoded, "Helvetica", 12.0, &GO).unwrap();
        let wide = text_width(text.as_bytes(), "Helvetica", 12.0, &GO).unwrap();
        assert!(narrow < wide);
        assert_eq!(wrap(text, "Helvetica", 12.0, (narrow + wide) / 2.0), [text]);
    }

    /// `TestWordWrapPropagatesCandidateMeasurementError` and `...CJKMeasurementError`.
    #[test]
    fn word_wrap_errors() {
        for (text, what) in [("word", "wrap candidate"), ("\u{5929}\u{5730}", "measure CJK")] {
            let err = word_wrap(text, "Missing", 12.0, 10.0, &GO).unwrap_err().to_string();
            assert!(err.contains(what) && err.contains("font Missing"), "{err}");
        }
        let stop = AtomicBool::new(true);
        let cancelled = word_wrap("text", "Helvetica", 12.0, 100.0, &stop);
        assert_eq!(cancelled, Err(Error::Cancelled));
    }

    /// `TestWordWrap`.
    #[test]
    fn word_wrap_table() {
        const LOREM: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit.";
        let words = [
            "Lorem", "ipsum", "dolor", "sit", "amet,", "consectetur", "adipiscing", "elit.",
        ];
        let cases: [(&str, f64, f64, &str, &[&str]); 17] = [
            ("Helvetica", 12.0, 10.0, "", &[""]),
            ("Helvetica", 12.0, 10.0, "   ", &[""]),
            ("Helvetica", 12.0, 10.0, "           ", &[""]),
            ("Helvetica", 12.0, 10.0, "      Indent line", &["      ", "Indent", "line"]),
            ("Helvetica", 12.0, 60.0, "\tTab Indent line", &["\tTab", "Indent line"]),
            ("Helvetica", 12.0, 200.0, "\tLong tab Indent line", &["\tLong tab Indent line"]),
            ("Helvetica", 12.0, 20.0, LOREM, &words),
            (
                "Helvetica",
                12.0,
                50.0,
                LOREM,
                &["Lorem", "ipsum", "dolor sit", "amet,", "consectetur", "adipiscing", "elit."],
            ),
            (
                "Helvetica",
                12.0,
                70.0,
                LOREM,
                &["Lorem ipsum", "dolor sit", "amet,", "consectetur", "adipiscing", "elit."],
            ),
            ("Courier", 24.0, 70.0, LOREM, &words),
            (
                "Helvetica",
                12.0,
                100.0,
                LOREM,
                &["Lorem ipsum dolor", "sit amet,", "consectetur", "adipiscing elit."],
            ),
            (
                "Helvetica",
                12.0,
                200.0,
                LOREM,
                &["Lorem ipsum dolor sit amet,", "consectetur adipiscing elit."],
            ),
            ("Helvetica", 12.0, 500.0, LOREM, &[LOREM]),
            (
                "Helvetica",
                12.0,
                100.0,
                "Lorem ipsum\ndolor sit amet,\n consectetur adipiscing\nelit.",
                &["Lorem ipsum", "dolor sit amet,", " consectetur", "adipiscing", "elit."],
            ),
            (
                "Helvetica",
                12.0,
                100.0,
                "Lorem ipsum dolor sit amet,\t\t\t consectetur\nadipiscing\telit.",
                &["Lorem ipsum dolor", "sit amet,", "consectetur", "adipiscing\telit."],
            ),
            (
                "Helvetica",
                12.0,
                100.0,
                "Lorem ipsum dolor sit amet,\n\tconsectetur adipiscing elit.",
                &["Lorem ipsum dolor", "sit amet,", "\tconsectetur", "adipiscing elit."],
            ),
            (
                "Helvetica",
                12.0,
                100.0,
                "Lorem ipsum dolor sit amet, consectetur\nadipiscing elit.",
                &["Lorem ipsum dolor", "sit amet,", "consectetur", "adipiscing elit."],
            ),
        ];
        for (font_name, size, max_width, text, want) in cases {
            assert_eq!(wrap(text, font_name, size, max_width), want, "{text:?} {max_width}");
        }
    }

    /// `TestWordWrapCJK` and `TestWordWrapExplicitNewline`.
    #[test]
    fn word_wrap_cjk_table() {
        let cases: [(f64, &str, &[&str]); 11] = [
            (
                100.0,
                "天地玄黄宇宙洪荒日月盈昃辰宿列张",
                &["天地玄黄", "宇宙洪荒", "日月盈昃", "辰宿列张"],
            ),
            (50.0, "天地玄黄宇宙洪荒", &["天地", "玄黄", "宇宙", "洪荒"]),
            (500.0, "天地玄黄", &["天地玄黄"]),
            (100.0, "僕生まれ育つ此郷里山", &["僕生まれ育", "つ此郷里", "山"]),
            (100.0, "안녕하세요 세계", &["안녕하세요 세계"]),
            (100.0, "Hello World", &["Hello World"]),
            (100.0, "Hello 世界 Test 測試", &["Hello 世界 Test", "測試"]),
            (500.0, "天地玄黄\n宇宙洪荒", &["天地玄黄", "宇宙洪荒"]),
            (500.0, "Hello\n世界", &["Hello", "世界"]),
            (500.0, "天地玄黄，\n宇宙洪荒。", &["天地玄黄，", "宇宙洪荒。"]),
            (500.0, "こんにちは\n世界\nHello", &["こんにちは", "世界", "Hello"]),
        ];
        for (max_width, text, want) in cases {
            assert_eq!(wrap(text, "Helvetica", 12.0, max_width), want, "{text}");
        }
    }

    /// `TestWordWrapPunctuationBoundary`.
    #[test]
    fn word_wrap_punctuation_boundaries() {
        for text in [
            "天地玄黄，宇宙洪荒。日月盈昃，辰宿列张。",
            "こんにちは、世界。テスト！",
            "안녕하세요. 세계. 테스트.",
            "天地（玄黄）宇宙（洪荒）日月（盈昃）",
            "テスト（カタカナ）世界（漢字）テスト",
            "天地「玄黄」宇宙「日月」盈昃",
        ] {
            let lines = wrap(text, "Helvetica", 12.0, 100.0);
            assert!(lines.len() >= 2, "{text}: {lines:?}");
            for (i, line) in lines.iter().enumerate() {
                let (first, last) = (line.chars().next(), line.chars().next_back());
                assert!(i == 0 || !first.is_some_and(is_closing_punct), "{lines:?}");
                let end = i + 1 == lines.len();
                assert!(end || !last.is_some_and(is_opening_punct), "{lines:?}");
            }
        }
    }

    /// `TestIsOpeningPunct` and `TestIsClosingPunct`.
    #[test]
    fn punctuation_classes() {
        let opening = "〈《「『【〔〖〘〚〝\u{ff02}\u{ff07}（［｀｛‘‚“„‹«";
        let closing = "、。〉》」』】〕〗〙〛〞〟！\u{ff02}\u{ff07}），．：；？］｝–—’”…›»\"'";
        assert!(opening.chars().all(is_opening_punct));
        assert!(closing.chars().all(is_closing_punct));
        assert!(!"、。〉」天A".chars().any(is_opening_punct));
        assert!(!"〈「（天A".chars().any(is_closing_punct));
    }

    /// `TestCanBreakAfterChar` and `TestCanBreakBeforeChar`.
    #[test]
    fn break_classes() {
        assert!("天中あいアカ한글，。）」Ａ］".chars().all(can_break_after_char));
        assert!(!"（「『【［｛Az0 \n".chars().any(can_break_after_char));
        assert!("天中あア한（「Ａ".chars().all(can_break_before_char));
        assert!(!"，。、）」！？．A ".chars().any(can_break_before_char));
    }

    #[test]
    fn line_metrics_and_alignment() {
        assert_eq!(format_font_size(12.0), "12");
        assert_eq!(format_font_size(10.125), "10.125");
        // Helvetica's box is -166 -225 1000 931.
        let (height, descent) = font_line_metrics("Helvetica", 1000.0, &GO).unwrap();
        assert_eq!((height, descent), (1156.0, 225.0));
        assert_eq!(font_size_for_line_height("Helvetica", 11.56, &GO), Ok(10.0));
        assert_eq!(aligned_field_text_x(0, 100.0, 40.0, 0.0), 2.0);
        assert_eq!(aligned_field_text_x(0, 100.0, 40.0, 3.0), 6.0);
        assert_eq!(aligned_field_text_x(1, 100.0, 40.0, 3.0), 30.0);
        assert_eq!(aligned_field_text_x(2, 100.0, 40.0, 3.0), 58.0);
    }
}
