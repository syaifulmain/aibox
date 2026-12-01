#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let colors = aibox_core::theme::parse_colors(text);
    let _ = aibox_core::theme::accent_foreground(&colors.accent);
    let _ = aibox_core::theme::read_key(text, "accent", "#FFD60A");
    let _ = aibox_core::theme::read_string_key(text, "mode");
    let _ = aibox_core::theme::parse_rounding(data);
});
