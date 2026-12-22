#![no_main]
use libfuzzer_sys::fuzz_target;
use pdf::model::EntryObject;
use pdf::object::Object;
use std::sync::Arc;

#[path = "../common.rs"]
mod common;

// Arbitrary bytes as a PDF: the header, cross-reference tables and streams, object streams, the
// repair scanner, decryption with the empty password, and the page tree, under the TIGHT limits.
// A panic, an allocation outside the limits or a hang is the finding; `settle` also checks that
// the ledger gives every byte back. The same input is then read lazily (`read_lazy`), and the
// bytes of up to 64 of its streams are loaded on demand.
fuzz_target!(|data: &[u8]| {
    let cancel = common::never();
    let cfg = common::config(pdf::Cmd::Validate);
    match pdf::api::read(data, &cfg, &cancel) {
        Ok(mut ctx) => {
            common::walk_pages(&mut ctx, &cancel);
            common::settle(ctx);
        }
        Err(e) => common::report(&e),
    }

    match pdf::api::read_lazy(Arc::new(data.to_vec()), &cfg, &cancel) {
        Ok(mut ctx) => {
            common::walk_pages(&mut ctx, &cancel);
            let mut streams: Vec<_> = ctx
                .xref
                .table
                .values()
                .filter_map(|e| match &e.object {
                    Some(EntryObject::Obj(Object::Stream(sd))) => Some((**sd).clone()),
                    _ => None,
                })
                .take(64)
                .collect();
            for sd in &mut streams {
                if let Err(e) = pdf::api::load_stream_raw(&ctx, sd, &cancel) {
                    common::report(&e);
                }
            }
            // The loaded copies hold ledger bytes until they drop.
            drop(streams);
            common::settle(ctx);
        }
        Err(e) => common::report(&e),
    }
});
