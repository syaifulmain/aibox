#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = aibox_core::i18n::Catalog::from_json_layers(&[data]);
});
