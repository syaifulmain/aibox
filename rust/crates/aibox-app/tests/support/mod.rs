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
