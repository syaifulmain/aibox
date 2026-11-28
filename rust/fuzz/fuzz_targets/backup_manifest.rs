#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = aibox_core::backup::read_backup_manifest_bytes_for_fuzz(data);
});
