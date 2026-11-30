//! Shared helpers for the custom (`harness = false`) Qt test binaries.

/// Answers nextest's custom-harness discovery protocol for a binary that runs
/// as a single unit.
///
/// nextest learns tests from `--list --format terse` and then runs one test
/// with `<name> --nocapture --exact`. Returns `true` after printing the single
/// `<name>: test` line, so the caller's `main` returns without starting Qt;
/// any other invocation returns `false` and runs the real scenarios.
pub fn nextest_list_only(name: &str) -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|arg| arg == "--list") {
        return false;
    }
    if !args.iter().any(|arg| arg == "--ignored") {
        println!("{name}: test");
    }
    true
}

/// Runs every scenario, isolating panics so one failure cannot skip shutdown.
///
/// These binaries own `main`, so a panic used to unwind past
/// `aibox_test_shutdown_gui_app` and the process then reported `SIGSEGV` after
/// the assertion message. Each scenario now runs inside `catch_unwind`, the
/// remaining scenarios still execute, and the returned exit code is non-zero
/// when any scenario failed. The default panic hook stays active so the
/// assertion location is still printed.
#[allow(dead_code)] // Every binary includes this module, but only some call it.
pub fn run_scenarios(scenarios: &[(&str, fn())]) -> u8 {
    println!("running {} tests", scenarios.len());
    let mut failures: Vec<(&str, String)> = Vec::new();
    for (name, scenario) in scenarios {
        match std::panic::catch_unwind(scenario) {
            Ok(()) => println!("test {name} ... ok"),
            Err(payload) => {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panicked without a message".to_string());
                println!("test {name} ... FAILED: {message}");
                failures.push((name, message));
            }
        }
    }
    let passed = scenarios.len() - failures.len();
    if failures.is_empty() {
        println!("test result: ok. {passed} passed; 0 failed");
        return 0;
    }
    println!(
        "test result: FAILED. {passed} passed; {} failed",
        failures.len()
    );
    for (name, message) in &failures {
        println!("    {name}: {message}");
    }
    1
}
