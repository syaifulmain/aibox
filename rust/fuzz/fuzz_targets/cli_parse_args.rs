#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let args: Vec<String> = text.split('\0').map(str::to_string).collect();
        let _ = aibox_core::cli::parse_args(&args);
    }
});
