#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut state = aibox_core::incus::list::CounterState::new();
    let defaults = aibox_core::incus::list::ParseDefaults {
        auto_snapshot: true,
        auto_stop: false,
        record_sessions: false,
    };
    let _ =
        aibox_core::incus::list::parse(data, "/tmp/aibox-workspace", &mut state, 0, defaults, true);
});
