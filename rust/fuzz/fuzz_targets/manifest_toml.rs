#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = aibox_core::config::manifest::parse_manifest_toml(text);
    // Port specs share the same hostile-input surface as `[network].ports`.
    if let Some(first_line) = text.lines().next() {
        let _ = aibox_core::config::manifest::parse_manifest_port_spec(first_line);
    }
});
