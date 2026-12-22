#![no_main]
use libfuzzer_sys::fuzz_target;
use pdf::form::{self, Form};
use pdf::model::Context;
use pdf::{Error, WriteEnv, api};
use std::sync::atomic::AtomicBool;

#[path = "../common.rs"]
mod common;

// Export then fill, as a caller does it: read a form, export it, change its values, drop the
// signature state and the rights, fill, validate and write. The last byte picks the changes, the
// bytes before it are the new text. A file that was written is read again; whether that read
// succeeds is not asserted.
fuzz_target!(|data: &[u8]| {
    let cancel = common::never();
    let cfg = common::config(pdf::Cmd::FillFormFields);
    let mut ctx = match api::read_validate_and_optimize(data, &cfg, &cancel) {
        Ok(ctx) => ctx,
        Err(e) => return common::report(&e),
    };
    if let Err(e) = export_and_fill(&mut ctx, data, &cancel) {
        common::report(&e);
    }
    common::settle(ctx);
});

fn export_and_fill(ctx: &mut Context, data: &[u8], cancel: &AtomicBool) -> Result<(), Error> {
    let env = WriteEnv::parity();
    let (mut group, _) = form::export_form(&mut ctx.xref, "", &env, cancel)?;
    let Some(mut f) = group.forms.pop() else {
        return Ok(());
    };
    if let Some((&pick, rest)) = data.split_last() {
        let tail = &rest[rest.len().saturating_sub(64)..];
        change(&mut f, pick, &String::from_utf8_lossy(tail));
    }
    ctx.xref.remove_signature();
    form::drop_form_rights(ctx);
    form::fill_form(ctx, &f, &env, cancel)?;
    api::validate_context(ctx, cancel)?;
    let out = api::write_context(ctx, &env, cancel)?;
    let cfg = common::config(pdf::Cmd::FillFormFields);
    if let Ok(back) = api::read_validate_and_optimize(&out, &cfg, cancel) {
        common::settle(back);
    }
    Ok(())
}

/// Sets every field: bit 0 of `pick` toggles the locks, bit 1 takes `text` for the choices too,
/// bit 2 the first option instead of the last.
fn change(f: &mut Form, pick: u8, text: &str) {
    let lock = pick & 1 != 0;
    let choose = |options: &[String]| {
        let option = if pick & 4 != 0 {
            options.first()
        } else {
            options.last()
        };
        match option {
            Some(o) if pick & 2 == 0 => o.clone(),
            _ => text.to_string(),
        }
    };
    for t in &mut f.text_fields {
        t.value = text.to_string();
        t.locked ^= lock;
    }
    for t in &mut f.date_fields {
        t.value = text.to_string();
        t.locked ^= lock;
    }
    for t in &mut f.check_boxes {
        t.value = !t.value;
        t.locked ^= lock;
    }
    for t in &mut f.radio_button_groups {
        t.value = choose(&t.options);
        t.locked ^= lock;
    }
    for t in &mut f.combo_boxes {
        t.value = choose(&t.options);
        t.locked ^= lock;
    }
    for t in &mut f.list_boxes {
        t.values = vec![choose(&t.options)];
        if t.multi {
            t.values.extend(t.options.first().cloned());
        }
        t.locked ^= lock;
    }
}
