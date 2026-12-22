//! Form export and fill: the fields of the form of a document as plain values (Go:
//! `pkg/pdfcpu/form`, export.go:45-889 and the helpers of form.go that it uses), and the fill of
//! its check boxes, radio button groups, text fields and date fields from such values (fill.go,
//! see [`fill_form`]).
//!
//! The model mirrors Go's export types. They have no JSON tags here: a caller that wants JSON
//! writes it from these fields. The `Pages` and `FileName` of Go's `Form`, which the export does
//! not fill, are not modelled.
//!
//! Dates: a text field is a [`DateField`] if its format action (`AFDate_FormatEx`) or its default
//! value or value has one of the 24 layouts of `primitives/date.go`.

mod ap_text;
mod da;
mod date;
mod export;
mod field;
mod fill;
#[cfg(test)]
mod fill_tests;
#[doc(hidden)]
pub mod layout;
mod nfc;
mod nfc_tables;
#[cfg(test)]
mod tests;

pub use export::export_form;
pub use field::flags;
pub use fill::{drop_form_rights, fill_form};

/// `Header`: the meta data of the exported document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Header {
    /// The base name of the source file.
    pub source: String,
    /// `pdf-rs` and the version of this crate.
    pub version: String,
    /// The time of the export, from the clock of the `WriteEnv`.
    pub creation: String,
    pub id: Vec<String>,
    pub title: String,
    pub author: String,
    pub creator: String,
    pub producer: String,
    pub subject: String,
    pub keywords: String,
}

/// `TextField`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextField {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub default: String,
    pub value: String,
    pub max_len: i64,
    pub multiline: bool,
    pub locked: bool,
}

/// `DateField`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DateField {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub format: String,
    pub default: String,
    pub value: String,
    pub locked: bool,
}

/// `CheckBox`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckBox {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub default: bool,
    pub value: bool,
    pub locked: bool,
}

/// `RadioButtonGroup`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RadioButtonGroup {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub options: Vec<String>,
    pub default: String,
    pub value: String,
    pub locked: bool,
}

/// `ComboBox`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComboBox {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub editable: bool,
    pub options: Vec<String>,
    pub default: String,
    pub value: String,
    pub locked: bool,
}

/// `ListBox`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListBox {
    pub pages: Vec<i64>,
    pub id: String,
    pub name: String,
    pub alt_name: String,
    pub multi: bool,
    pub options: Vec<String>,
    pub defaults: Vec<String>,
    pub values: Vec<String>,
    pub locked: bool,
}

/// `Form`: the exported fields by kind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Form {
    pub text_fields: Vec<TextField>,
    pub date_fields: Vec<DateField>,
    pub check_boxes: Vec<CheckBox>,
    pub radio_button_groups: Vec<RadioButtonGroup>,
    pub combo_boxes: Vec<ComboBox>,
    pub list_boxes: Vec<ListBox>,
}

/// `FormGroup`: a header and the forms (one) of a document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormGroup {
    pub header: Header,
    pub forms: Vec<Form>,
}
