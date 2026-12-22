//! The date formats of date fields (Go: pkg/pdfcpu/primitives/date.go:28-100).
//!
//! A format is the layout of Go's `time.Parse` and its external name. Go's `DateFormat` also has
//! `DateFormatForFmtInt` and `validate`; the export needs neither. [`parses`] is `time.Parse` for
//! the layouts of the table only (`2006`, `01`, `02`, `1`, `2` and the separators `-`, `/`, `.`),
//! as a yes or no.

use crate::object::date::days_in_month;

/// The layout and the external name of each supported format, in Go's order (the first layout a
/// date parses with wins).
const FORMATS: [(&str, &str); 24] = [
    // based on separator '-'
    ("2006-1-2", "yyyy-m-d"),
    ("2006-2-1", "yyyy-d-m"),
    ("2006-01-02", "yyyy-mm-dd"),
    ("2006-02-01", "yyyy-dd-mm"),
    ("02-01-2006", "dd-mm-yyyy"),
    ("01-02-2006", "mm-dd-yyyy"),
    ("2-1-2006", "d-m-yyyy"),
    ("1-2-2006", "m-d-yyyy"),
    // based on separator '/'
    ("2006/1/2", "yyyy/m/d"),
    ("2006/2/1", "yyyy/d/m"),
    ("2006/01/02", "yyyy/mm/dd"),
    ("2006/02/01", "yyyy/dd/mm"),
    ("02/01/2006", "dd/mm/yyyy"),
    ("01/02/2006", "mm/dd/yyyy"),
    ("2/1/2006", "d/m/yyyy"),
    ("1/2/2006", "m/d/yyyy"),
    // based on separator '.'
    ("2006.1.2", "yyyy.m.d"),
    ("2006.2.1", "yyyy.d.m"),
    ("2006.01.02", "yyyy.mm.dd"),
    ("2006.02.01", "yyyy.dd.mm"),
    ("02.01.2006", "dd.mm.yyyy"),
    ("01.02.2006", "mm.dd.yyyy"),
    ("2.1.2006", "d.m.yyyy"),
    ("1.2.2006", "m.d.yyyy"),
];

/// `DateFormatForFmtExt`: the external name of the format `ext` names (case is ignored).
pub(super) fn for_fmt_ext(ext: &str) -> Option<&'static str> {
    let s = ext.to_lowercase();
    FORMATS.iter().find(|f| f.1 == s).map(|f| f.1)
}

/// `DateFormatForDate`: the external name of the first format `date` parses with.
pub(super) fn for_date(date: &str) -> Option<&'static str> {
    FORMATS
        .iter()
        .find(|f| parses(f.0, date.as_bytes()))
        .map(|f| f.1)
}

/// `getnum`: one or two digits (exactly two if `fixed`) and the rest.
fn getnum(s: &[u8], fixed: bool) -> Option<(i64, &[u8])> {
    let d0 = *s.first().filter(|d| d.is_ascii_digit())?;
    let n0 = i64::from(d0 - b'0');
    match s.get(1) {
        Some(d1) if d1.is_ascii_digit() => Some((
            n0 * 10 + i64::from(d1 - b'0'),
            s.get(2..).unwrap_or_default(),
        )),
        _ if fixed => None,
        _ => Some((n0, s.get(1..).unwrap_or_default())),
    }
}

/// `time.Parse(layout, value)` succeeds: the digits of each field, a month of 1 to 12, a day that
/// the month has in that year, the separators as they are, and nothing left over.
fn parses(layout: &str, value: &[u8]) -> bool {
    let (mut l, mut v) = (layout.as_bytes(), value);
    let (mut year, mut month, mut day) = (0i64, 0i64, 0i64);
    while let Some(&c) = l.first() {
        if let Some(rest) = l.strip_prefix(b"2006") {
            let Some(y) = v.get(..4).filter(|y| y.iter().all(u8::is_ascii_digit)) else {
                return false;
            };
            year = y.iter().fold(0i64, |a, d| a * 10 + i64::from(d - b'0'));
            (l, v) = (rest, v.get(4..).unwrap_or_default());
        } else if let Some(rest) = l.strip_prefix(b"01") {
            let Some((n, r)) = getnum(v, true) else {
                return false;
            };
            (month, l, v) = (n, rest, r);
        } else if let Some(rest) = l.strip_prefix(b"02") {
            let Some((n, r)) = getnum(v, true) else {
                return false;
            };
            (day, l, v) = (n, rest, r);
        } else if let Some(rest) = l.strip_prefix(b"1") {
            let Some((n, r)) = getnum(v, false) else {
                return false;
            };
            (month, l, v) = (n, rest, r);
        } else if let Some(rest) = l.strip_prefix(b"2") {
            let Some((n, r)) = getnum(v, false) else {
                return false;
            };
            (day, l, v) = (n, rest, r);
        } else {
            if v.first() != Some(&c) {
                return false;
            }
            (l, v) = (
                l.get(1..).unwrap_or_default(),
                v.get(1..).unwrap_or_default(),
            );
        }
    }
    v.is_empty() && (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_names_ignore_case() {
        assert_eq!(for_fmt_ext("DD/MM/YYYY"), Some("dd/mm/yyyy"));
        assert_eq!(for_fmt_ext("yyyy-m-d"), Some("yyyy-m-d"));
        assert_eq!(for_fmt_ext("yyyy"), None);
        assert_eq!(for_fmt_ext(""), None);
    }

    // The first layout that parses wins, as in Go's table order.
    #[test]
    fn the_first_layout_that_parses_wins() {
        assert_eq!(for_date("2020-05-06"), Some("yyyy-m-d"));
        assert_eq!(for_date("2020-5-6"), Some("yyyy-m-d"));
        assert_eq!(for_date("2020/13/01"), Some("yyyy/d/m"));
        assert_eq!(for_date("31.12.2020"), Some("dd.mm.yyyy"));
        assert_eq!(for_date("12/31/2020"), Some("mm/dd/yyyy"));
        assert_eq!(for_date("1.2.2020"), Some("d.m.yyyy"));
    }

    #[test]
    fn dates_that_do_not_exist_do_not_parse() {
        assert_eq!(for_date("2021-02-29"), None);
        assert_eq!(for_date("2020-02-29"), Some("yyyy-m-d"));
        assert_eq!(for_date("2020-00-10"), None);
        assert_eq!(for_date("2020-13-13"), None);
        assert_eq!(for_date("2020-1-32"), None);
        assert_eq!(for_date("0000-02-29"), Some("yyyy-m-d"));
    }

    #[test]
    fn malformed_text_does_not_parse() {
        for s in [
            "",
            "2020",
            "2020-05",
            "2020-05-06x",
            " 2020-05-06",
            "20a0-05-06",
            "+020-05-06",
            "2020-5-6-7",
            "2020_05_06",
            "\u{e4}\u{e4}\u{e4}\u{e4}-05-06",
        ] {
            assert_eq!(for_date(s), None, "{s:?}");
        }
    }

    // `01` and `02` need two digits; `1` and `2` take one or two.
    #[test]
    fn fixed_width_fields() {
        assert!(parses("2006-01-02", b"2020-05-06"));
        assert!(!parses("2006-01-02", b"2020-5-06"));
        assert!(!parses("2006-01-02", b"2020-05-6"));
        assert!(parses("2006-1-2", b"2020-05-06"));
        assert!(parses("2006-1-2", b"2020-5-6"));
        assert!(!parses("2006-1-2", b"2020-5-"));
    }
}
