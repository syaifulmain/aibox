use std::{env, path::PathBuf, process::Command};

use cxx_qt_build::CxxQtBuilder;

/// Avoid `qt-build-utils` falling back to `-fuse-ld=gold`, which is deprecated
/// in GNU binutils and triggers a compiler warning on every link step. Prefer
/// `lld` or `mold` when available on the host; otherwise keep the standard GNU
/// `ld` (`bfd`) linker by marking `-fuse-ld` as already configured for this
/// build script process.
fn configure_linker() {
    let flags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    if flags.contains("-fuse-ld") {
        return;
    }

    let has_tool = |cmd: &str| Command::new(cmd).arg("--help").output().is_ok();
    if has_tool("lld") {
        println!("cargo::rustc-link-arg=-fuse-ld=lld");
    } else if has_tool("mold") {
        println!("cargo::rustc-link-arg=-fuse-ld=mold");
    }

    let updated = if flags.is_empty() {
        "-C\x1flink-arg=-fuse-ld=bfd".to_string()
    } else {
        format!("{flags}\x1f-C\x1flink-arg=-fuse-ld=bfd")
    };
    env::set_var("CARGO_ENCODED_RUSTFLAGS", updated);
}

/// Qt installs `qpa/qwindowsysteminterface.h` and other implementation headers
/// only under the versioned module directory. The offscreen interaction tests
/// inject synthetic platform key events through it so QML `Shortcut` bindings
/// see the same path as real input.
fn qt_gui_qpa_include_dir() -> Option<PathBuf> {
    for tool in ["qmake6", "qmake", "qtpaths6", "qtpaths"] {
        let Ok(headers) = Command::new(tool)
            .args(["-query", "QT_INSTALL_HEADERS"])
            .output()
        else {
            continue;
        };
        if !headers.status.success() {
            continue;
        }
        let Ok(version) = Command::new(tool).args(["-query", "QT_VERSION"]).output() else {
            continue;
        };
        if !version.status.success() {
            continue;
        }
        let headers = String::from_utf8_lossy(&headers.stdout).trim().to_string();
        let version = String::from_utf8_lossy(&version.stdout).trim().to_string();
        let dir = PathBuf::from(headers)
            .join("QtGui")
            .join(version)
            .join("QtGui");
        if dir.is_dir() {
            return Some(dir);
        }
    }
    None
}

fn main() {
    configure_linker();

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root_dir = manifest_dir
        .join("../../..")
        .canonicalize()
        .expect("repo root");
    let cpp_dir = manifest_dir.join("cpp");

    let cpp_sources = [
        cpp_dir.join("main.cpp"),
        cpp_dir.join("shim/clipboard_shim.cpp"),
        cpp_dir.join("shim/qml_helpers.cpp"),
        cpp_dir.join("shim/qml_test_scenarios.cpp"),
        cpp_dir.join("shim/qml_test_keyboard.cpp"),
        cpp_dir.join("shim/qml_test_support.cpp"),
        cpp_dir.join("shim/test_helpers.cpp"),
        cpp_dir.join("shim/translator_shim.cpp"),
    ];

    for src in &cpp_sources {
        println!("cargo::rerun-if-changed={}", src.display());
    }
    println!(
        "cargo::rerun-if-changed={}",
        root_dir.join("src/qml").display()
    );
    println!(
        "cargo::rerun-if-changed={}",
        root_dir.join("src/i18n").display()
    );

    let include_dev_gallery = env::var("PROFILE").as_deref() == Ok("debug")
        || env::var_os("CARGO_FEATURE_DEV_GALLERY").is_some();

    let mut builder = CxxQtBuilder::new()
        .qt_module("Gui")
        .qt_module("Qml")
        .qt_module("Quick")
        .qt_module("QuickControls2")
        .qt_module("DBus")
        .qt_module("Network")
        .qrc(root_dir.join("src/resources.qrc"))
        .file("src/qt_backend.rs")
        .file("src/qt_theme.rs")
        .file("src/qt_translator.rs")
        .cpp_files(cpp_sources.iter());

    if include_dev_gallery {
        builder = builder.qrc(root_dir.join("src/dev_resources.qrc"));
    }

    let source_dir_define = format!("\"{}\"", root_dir.display());
    let qpa_include_dir = qt_gui_qpa_include_dir();
    // SAFETY: We only configure C++17 and include paths for the Qt C++ shims.
    unsafe {
        builder = builder.cc_builder(move |cc| {
            cc.std("c++17");
            cc.include(&cpp_dir);
            if let Some(dir) = qpa_include_dir.as_ref() {
                cc.include(dir);
            }
            cc.define("AIBOX_SOURCE_DIR", source_dir_define.as_str());
        });
    }

    builder.build();
}
