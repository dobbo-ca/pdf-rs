//! Fonts (Go: pkg/font). This is the TrueType install path and subsetter of `install.go` and the
//! validation of `metrics.go`, and the process-wide repository that holds the one installed
//! font, the embedded Roboto Regular.
//!
//! Go's repository is a directory of gob files that `InitializeConfiguration` fills with Roboto
//! (model/configuration.go:724). Here [`repository`] installs the embedded Roboto once, in
//! memory, through the same path as Go's `installFontFromBytes` (`headerAndTables`, the eight
//! table parsers, `createTTF`, `light`, `validateTTFLight`), and keeps the result in a
//! `OnceLock`. The font does not come from the input, so nothing is charged to the ledger, and
//! the install has no cancel point, as Go's has none. If the install fails the repository is
//! `None`, which is Go's repository with no font installed.
//!
//! Not ported: sanitising the PostScript name (the name of Roboto is fixed and a test pins it),
//! gob, directories, collections and `cloneTTFLight`.
//!
//! [`dict`] makes and updates the Type 0 font objects of a document.
//!
//! The module is public only for the parity oracle, which calls [`roboto`], [`subset`] and the
//! functions of [`repository`](mod@repository) and [`dict`].

use crate::error::Error;
use crate::write::check;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

/// `invalidFontData`: the text of Go's `ErrInvalidFontData`, after the message.
fn invalid_data(msg: impl Into<String>) -> Error {
    Error::Corrupt(format!("{}: invalid font data", msg.into()))
}

/// `invalid_data(format!(..))`.
macro_rules! invalid {
    ($($arg:tt)*) => {
        $crate::font::invalid_data(format!($($arg)*))
    };
}

/// `Err(invalid!(..))`.
macro_rules! fail {
    ($($arg:tt)*) => {
        Err($crate::font::invalid_data(format!($($arg)*)))
    };
}

mod cmap;
pub mod dict;
mod metrics;
pub mod repository;
mod subset;
mod ttf;

pub use metrics::TTFLight;
#[doc(hidden)]
pub use subset::subset;

use metrics::validate_ttf_light;
use ttf::{
    header_and_tables, install_true_type_rep, read_font_header, read_table_directory,
    validate_table_directory,
};

/// The largest font file, in bytes (Go `maxFontFileSize`).
const MAX_FONT_FILE_SIZE: u64 = 256 << 20;
/// The largest table, in bytes (Go `maxFontTableSize`).
const MAX_FONT_TABLE_SIZE: u32 = 128 << 20;
/// The most tables in one font (Go `maxFontTableCount`).
const MAX_FONT_TABLE_COUNT: usize = 1024;

/// The name Roboto is installed and looked up under.
pub(crate) const ROBOTO: &str = "Roboto-Regular";

/// Roboto Regular 2.137 (Apache-2.0), from pdf-go's `pkg/testdata/fonts`.
static ROBOTO_TTF: &[u8] = include_bytes!("Roboto-Regular.ttf");

/// `Err(invalid_data(msg))`.
fn bad_data<T>(msg: &str) -> Result<T, Error> {
    Err(invalid_data(msg))
}

/// `fmt.Errorf("%s: %w", msg, err)` on a failed `r`.
fn wrap<T>(r: Result<T, Error>, msg: &'static str) -> Result<T, Error> {
    r.map_err(|e| e.context(msg))
}

/// An installed font: its metrics and the normalised font file (Go's `ttf` as gob stores it).
pub(crate) struct Installed {
    pub(crate) light: TTFLight,
    pub(crate) font_file: Vec<u8>,
}

/// `validateDecodedFontFile`: the font file has a valid header and table directory.
fn validate_decoded_font_file(bb: &[u8]) -> Result<(), Error> {
    if bb.is_empty() {
        return Err(Error::Corrupt("missing font data".into()));
    }
    let size = bb.len() as i64;
    let header = read_font_header(bb, 0, size);
    let (_, table_count) = wrap(header, "font file header")?;
    let directory = read_table_directory(bb, 0, size, table_count);
    let directory = wrap(directory, "font file table directory")?;
    let checked = validate_table_directory(directory, size, table_count);
    wrap(checked, "font file table directory")
}

/// `validateDecodedTTF`: the metrics, then the font file.
fn validate_decoded_ttf(
    light: &TTFLight,
    font_file: &[u8],
    cancel: &AtomicBool,
) -> Result<(), Error> {
    wrap(validate_ttf_light(light, cancel), "font metrics")?;
    check(cancel)?;
    wrap(validate_decoded_font_file(font_file), "embedded font file")?;
    check(cancel)
}

/// `r` with `font {font_name}: {what}` in front of its error.
fn in_font<T>(r: Result<T, Error>, font_name: &str, what: &str) -> Result<T, Error> {
    let msg = format!("font {font_name}: {what}");
    r.map_err(|e| e.context(msg))
}

/// `installFontFromBytes`, in memory: parses `bb`, builds the font file, and validates both what
/// `ReadFont` and `UserFont` validate on a read of the installed font.
fn install_font_from_bytes(font_name: &str, bb: &[u8]) -> Result<Installed, Error> {
    let parsed = header_and_tables(bb, 0, bb.len() as i64);
    let (header, mut tables) = in_font(parsed, font_name, "parse tables")?;
    let fd = install_true_type_rep(&header, &mut tables);
    let fd = in_font(fd, font_name, "install")?;
    let light = fd.light();
    let never = AtomicBool::new(false);
    let valid = validate_decoded_ttf(&light, &fd.font_file, &never);
    in_font(valid, font_name, "validate")?;
    Ok(Installed {
        light,
        font_file: fd.font_file,
    })
}

/// The installed fonts (Go's `Repository` over a font directory): Roboto only.
pub(crate) struct Repository {
    roboto: Installed,
}

impl Repository {
    /// `userFont`: the installed font `font_name`, if any.
    pub(crate) fn user_font(&self, font_name: &str) -> Option<&Installed> {
        (font_name == ROBOTO).then_some(&self.roboto)
    }
}

static REPOSITORY: OnceLock<Option<Repository>> = OnceLock::new();

/// The process-wide repository: `None` if the embedded Roboto does not install.
pub(crate) fn repository() -> Option<&'static Repository> {
    let repo = REPOSITORY.get_or_init(|| {
        let roboto = install_font_from_bytes(ROBOTO, ROBOTO_TTF).ok()?;
        Some(Repository { roboto })
    });
    repo.as_ref()
}

/// The metrics and the installed font file of Roboto Regular, or `None` if it did not install.
/// For the parity oracle; not part of the API.
#[doc(hidden)]
pub fn roboto() -> Option<(&'static TTFLight, &'static [u8])> {
    let font = repository()?.user_font(ROBOTO)?;
    Some((&font.light, &font.font_file))
}

#[cfg(test)]
mod tests {
    use super::ttf::calc_table_checksum;
    use super::*;

    /// The directory of a font file: tag, checksum, offset and length of each table.
    fn directory(bb: &[u8]) -> Vec<(String, u32, u32, u32)> {
        let count = usize::from(u16::from_be_bytes([bb[4], bb[5]]));
        let be = |i: usize| u32::from_be_bytes([bb[i], bb[i + 1], bb[i + 2], bb[i + 3]]);
        let mut dir = Vec::new();
        for i in 0..count {
            let at = 12 + i * 16;
            let tag = String::from_utf8_lossy(&bb[at..at + 4]).into_owned();
            dir.push((tag, be(at + 4), be(at + 8), be(at + 12)));
        }
        dir
    }

    #[test]
    fn roboto_installs_with_its_postscript_name() {
        let (light, file) = roboto().expect("Roboto installs");
        // Sanitising is not ported, so the name is pinned.
        assert_eq!(light.postscript_name, ROBOTO);
        assert_eq!(light.units_per_em, 2048);
        assert_eq!(light.glyph_count, 1294);
        assert_eq!(light.hor_metrics_count, 1294);
        assert_eq!(light.glyph_widths.len(), 1294);
        assert_eq!((light.ll_x, light.ll_y), (-736.0, -270.0));
        assert_eq!((light.ur_x, light.ur_y), (1148.0, 1056.0));
        assert_eq!(light.italic_angle, 0.0);
        assert!(!light.protected && !light.fixed_pitch && !light.bold);
        assert!(light.chars.contains_key(&0x41));
        assert_eq!(light.planes.get(&0), Some(&true));
        assert_eq!(&file[..4], b"\x00\x01\x00\x00");
    }

    #[test]
    fn roboto_font_file_directory() {
        let (_, file) = roboto().expect("Roboto installs");
        let dir = directory(file);
        let tags: Vec<&str> = dir.iter().map(|d| d.0.as_str()).collect();
        let want = [
            "GDEF", "GPOS", "GSUB", "OS/2", "cmap", "cvt ", "fpgm", "gasp", "glyf", "hdmx", "head",
            "hhea", "hmtx", "loca", "maxp", "name", "post", "prep",
        ];
        assert_eq!(tags, want);
        let first = 12 + 16 * want.len() as u32;
        assert_eq!(dir[0].2, first);
        for (tag, checksum, offset, length) in &dir {
            let start = *offset as usize;
            let padded = (*length as usize).div_ceil(4) * 4;
            assert_eq!(start % 4, 0, "{tag}");
            let data = &file[start..start + padded];
            let sum = calc_table_checksum(tag.as_bytes(), data);
            assert_eq!(*checksum, sum, "{tag}");
        }
        assert_eq!(dir[10].3, 54, "head length");
        assert_eq!(dir[16].3, 32, "post length");
    }

    #[test]
    fn roboto_install_is_idempotent() {
        let install = || install_font_from_bytes(ROBOTO, ROBOTO_TTF);
        let a = install().expect("installs");
        let b = install().expect("installs");
        assert_eq!(a.light, b.light);
        assert_eq!(a.font_file, b.font_file);
        // The installed file installs again to the same bytes.
        let again = install_font_from_bytes(ROBOTO, &a.font_file);
        let c = again.expect("reinstalls");
        assert_eq!(a.font_file, c.font_file);
    }

    #[test]
    fn repository_has_only_roboto() {
        let repo = repository().expect("repository");
        assert!(repo.user_font(ROBOTO).is_some());
        assert!(repo.user_font("Helvetica").is_none());
    }

    /// `TestInstallRejectsUnsupportedFontFormat`.
    #[test]
    fn install_rejects_cff_as_unsupported_not_invalid() {
        let mut bb = [0; 12];
        bb[..4].copy_from_slice(b"OTTO");
        let err = install_error(&bb);
        assert!(err.contains("unsupported font format"), "{err}");
        assert!(!err.contains("invalid font data"), "{err}");
    }

    fn header(table_count: u16) -> Vec<u8> {
        let mut h = vec![0; 12];
        h[..4].copy_from_slice(b"\x00\x01\x00\x00");
        h[4..6].copy_from_slice(&table_count.to_be_bytes());
        h
    }

    fn message<T>(r: Result<T, Error>) -> String {
        r.err().map(|e| e.to_string()).unwrap_or_default()
    }

    fn install_error(bb: &[u8]) -> String {
        message(install_font_from_bytes("t.ttf", bb))
    }

    /// `TestInstallFontFromBytesRejectsOversizedTableWithoutPanic`.
    #[test]
    fn install_rejects_oversized_table() {
        let mut bb = header(1);
        bb.resize(28, 0);
        bb[12..16].copy_from_slice(b"name");
        bb[20..24].copy_from_slice(&28u32.to_be_bytes());
        bb[24..28].copy_from_slice(&u32::MAX.to_be_bytes());
        let err = install_error(&bb);
        assert!(err.contains("table name"), "{err}");
        assert!(err.contains("exceeds limit"), "{err}");
        assert!(err.ends_with("invalid font data"), "{err}");
    }

    /// `TestInstallFontFromBytesExposesMalformedHeaderSentinel`.
    #[test]
    fn install_rejects_malformed_header() {
        for bb in [vec![0, 1], vec![0; 12]] {
            let err = install_error(&bb);
            assert!(err.contains("parse tables"), "{err}");
            assert!(err.ends_with("invalid font data"), "{err}");
        }
    }

    /// `TestInstallRejectsDuplicateTableTagsBeforeReadingTableData`.
    #[test]
    fn install_rejects_duplicate_table_tags() {
        let mut bb = header(2);
        bb.resize(44, 0);
        for at in [12, 28] {
            bb[at..at + 4].copy_from_slice(b"name");
            bb[at + 8..at + 12].copy_from_slice(&44u32.to_be_bytes());
        }
        let err = install_error(&bb);
        assert!(err.contains("duplicate table tag \"name\""), "{err}");
    }

    /// `TestFontAllocationLimitsRejectBeforeAllocation`.
    #[test]
    fn allocation_limits_reject_before_allocation() {
        let h = header(MAX_FONT_TABLE_COUNT as u16 + 1);
        let err = message(read_font_header(&h, 0, h.len() as i64));
        assert!(err.contains("table count"), "{err}");

        let h = header(1);
        let size = MAX_FONT_FILE_SIZE as i64 + 1;
        let err = message(read_font_header(&h, 0, size));
        assert!(err.contains("font size"), "{err}");

        let mut bb = header(1);
        bb.resize(28, 0);
        bb[12..16].copy_from_slice(b"name");
        bb[20..24].copy_from_slice(&28u32.to_be_bytes());
        let over = (MAX_FONT_TABLE_SIZE + 1).to_be_bytes();
        bb[24..28].copy_from_slice(&over);
        assert!(install_error(&bb).contains("exceeds limit"));

        let mut dir = header(3);
        dir.resize(12 + 3 * 16, 0);
        for (i, tag) in [b"one1", b"two2", b"tre3"].into_iter().enumerate() {
            let at = 12 + i * 16;
            dir[at..at + 4].copy_from_slice(tag);
            dir[at + 8..at + 12].copy_from_slice(&60u32.to_be_bytes());
            let max = MAX_FONT_TABLE_SIZE.to_be_bytes();
            dir[at + 12..at + 16].copy_from_slice(&max);
        }
        let size = MAX_FONT_FILE_SIZE as i64;
        let err = message(header_and_tables(&dir, 0, size));
        assert!(err.contains("table data size"), "{err}");
    }

    /// `TestValidateDecodedFontFileStructure`: a font file needs a header and a table directory
    /// that fit in it.
    #[test]
    fn validate_decoded_font_file_structure() {
        let err = message(validate_decoded_font_file(&[]));
        assert_eq!(err, "missing font data");

        let err = message(validate_decoded_font_file(&header(1)));
        assert!(err.contains("table directory"), "{err}");

        let mut bb = header(1);
        bb.resize(28, 0);
        bb[12..16].copy_from_slice(b"head");
        bb[20..24].copy_from_slice(&28u32.to_be_bytes());
        let over = (MAX_FONT_TABLE_SIZE + 1).to_be_bytes();
        bb[24..28].copy_from_slice(&over);
        let err = message(validate_decoded_font_file(&bb));
        assert!(err.contains("exceeds limit"), "{err}");

        let (_, file) = roboto().expect("Roboto installs");
        assert!(validate_decoded_font_file(file).is_ok());
    }

    #[test]
    fn install_honours_cancel_in_validation() {
        let (light, file) = roboto().expect("Roboto installs");
        let cancelled = AtomicBool::new(true);
        let err = validate_decoded_ttf(light, file, &cancelled).err();
        assert!(err.is_some_and(|e| matches!(e.root(), Error::Cancelled)));
    }
}
