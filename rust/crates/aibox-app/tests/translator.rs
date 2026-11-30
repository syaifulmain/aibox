//! Drives `TranslatorState` catalogs through the test-only C++ probes.
//!
//! The catalogs live in unique temporary directories, so no Qt resource,
//! desktop locale, or developer configuration is modified by these cases.

#[path = "support/backend_harness.rs"]
mod harness;
mod support;

use std::ffi::CString;
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;

use aibox_app as _;
use harness::{aibox_test_init_gui_app, aibox_test_shutdown_gui_app, TempDir};
use serde_json::{json, Value};

extern "C" {
    fn aibox_test_translator_new() -> *mut c_void;
    fn aibox_test_translator_free(ptr: *mut c_void);
    fn aibox_test_translator_configure(
        ptr: *mut c_void,
        language_file: *const c_char,
        catalog_directory: *const c_char,
    );
    fn aibox_test_translator_language(ptr: *mut c_void, buf: *mut c_char, buf_len: c_int) -> c_int;
    fn aibox_test_translator_is_empty(ptr: *mut c_void) -> bool;
    fn aibox_test_translator_translate(
        ptr: *mut c_void,
        source_text: *const c_char,
        n: c_int,
        buf: *mut c_char,
        buf_len: c_int,
    ) -> c_int;
}

struct TranslatorHandle(*mut c_void);

impl TranslatorHandle {
    fn new() -> Self {
        let ptr = unsafe { aibox_test_translator_new() };
        assert!(!ptr.is_null(), "TranslatorState allocation failed");
        Self(ptr)
    }

    fn configure(&self, language_file: &Path, catalog_directory: &Path) {
        let language =
            CString::new(language_file.to_string_lossy().as_ref()).expect("language path");
        let catalogs =
            CString::new(catalog_directory.to_string_lossy().as_ref()).expect("catalog dir");
        unsafe { aibox_test_translator_configure(self.0, language.as_ptr(), catalogs.as_ptr()) };
    }

    fn language(&self) -> String {
        read_string(|buf, len| unsafe { aibox_test_translator_language(self.0, buf, len) })
    }

    fn is_empty(&self) -> bool {
        unsafe { aibox_test_translator_is_empty(self.0) }
    }

    fn translate(&self, source_text: &str, n: i32) -> Value {
        let source = CString::new(source_text).expect("source text");
        let text = read_string(|buf, len| unsafe {
            aibox_test_translator_translate(self.0, source.as_ptr(), n, buf, len)
        });
        serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invalid translation JSON {text:?}: {err}"))
    }
}

impl Drop for TranslatorHandle {
    fn drop(&mut self) {
        unsafe { aibox_test_translator_free(self.0) };
    }
}

fn read_string(call: impl FnOnce(*mut c_char, c_int) -> c_int) -> String {
    let mut buf = vec![0u8; 16384];
    let _ = call(buf.as_mut_ptr() as *mut c_char, buf.len() as c_int);
    String::from_utf8_lossy(&buf)
        .trim_end_matches('\0')
        .to_string()
}

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create translator fixture dir");
    }
    fs::write(path, contents).expect("write translator fixture file");
}

fn english_catalog(temp: &TempDir, name: &str, contents: &str) -> std::path::PathBuf {
    let dir = temp.path().join(name);
    write_file(&dir.join("en.json"), contents);
    dir
}

fn assert_translation(state: &TranslatorHandle, source: &str, n: i32, expected: &str) {
    let result = state.translate(source, n);
    assert_eq!(
        result.get("found"),
        Some(&json!(true)),
        "translation missing for '{source}' n={n}: {result}"
    );
    assert_eq!(result.get("text").and_then(Value::as_str), Some(expected));
}

fn assert_not_found(state: &TranslatorHandle, source: &str) {
    let result = state.translate(source, -1);
    assert_eq!(result.get("found"), Some(&json!(false)));
    assert_eq!(result.get("text"), Some(&json!("")));
}

fn test_translator_lookup_and_plurals() {
    let temp = TempDir::new("translator-valid");
    let language_file = temp.path().join("language");
    write_file(&language_file, "en\n");
    let catalog = english_catalog(
        &temp,
        "catalog",
        r#"{"hello":"Hello","items":{"one":"%n item","other":"%n items"}}"#,
    );
    let state = TranslatorHandle::new();
    state.configure(&language_file, &catalog);

    assert_eq!(state.language(), "en");
    assert!(!state.is_empty(), "a valid catalog was not loaded");
    assert_translation(&state, "hello", -1, "Hello");
    assert_translation(&state, "items", 0, "%n items");
    assert_translation(&state, "items", 1, "%n item");
    assert_translation(&state, "items", 5, "%n items");
    assert_not_found(&state, "missing-key");
}

fn test_translator_malformed_and_missing_catalogs() {
    let temp = TempDir::new("translator-invalid");
    let language_file = temp.path().join("language");
    write_file(&language_file, "en\n");
    let catalog = english_catalog(&temp, "broken", "{ this is not JSON");
    let state = TranslatorHandle::new();
    state.configure(&language_file, &catalog);
    assert!(state.is_empty(), "malformed JSON produced a catalog");
    assert_not_found(&state, "hello");

    state.configure(&language_file, &temp.path().join("no-catalogs"));
    assert!(state.is_empty(), "a missing catalog dir produced a catalog");
    assert_not_found(&state, "hello");
}

fn test_translator_language_fallback_and_reconfigure() {
    let temp = TempDir::new("translator-reconfigure");
    let language_file = temp.path().join("language");
    write_file(&language_file, "en_US\n");
    let first = english_catalog(&temp, "first", r#"{"hello":"Hello","only-first":"First"}"#);
    let second = english_catalog(&temp, "second", r#"{"hello":"Bonjour"}"#);
    let state = TranslatorHandle::new();
    state.configure(&language_file, &first);

    // `en_US` is not a valid Omarchy code, so it falls back to `en` and loads
    // the English catalog instead of a non-existent `en_US.json`.
    assert_eq!(state.language(), "en");
    assert_translation(&state, "hello", -1, "Hello");

    state.configure(&language_file, &second);
    assert_eq!(state.language(), "en");
    assert_translation(&state, "hello", -1, "Bonjour");
    assert_not_found(&state, "only-first");
}

fn main() {
    if support::nextest_list_only("translator") {
        return;
    }

    let _ = aibox_app::ensure_cxx_qt_linked();
    unsafe { aibox_test_init_gui_app() };

    let tests: &[(&str, fn())] = &[
        (
            "translator_lookup_and_plurals",
            test_translator_lookup_and_plurals,
        ),
        (
            "translator_malformed_and_missing_catalogs",
            test_translator_malformed_and_missing_catalogs,
        ),
        (
            "translator_language_fallback_and_reconfigure",
            test_translator_language_fallback_and_reconfigure,
        ),
    ];

    println!("running {} tests", tests.len());
    for (name, f) in tests {
        f();
        println!("test {name} ... ok");
    }
    println!("test result: ok. {} passed; 0 failed", tests.len());
    unsafe { aibox_test_shutdown_gui_app() };
}
