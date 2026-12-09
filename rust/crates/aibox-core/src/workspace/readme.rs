//! Read, write, and illustrate the environment's `README/` bundle.
//!
//! The README lives in its own folder beside `home/` and `root/`, so the
//! Markdown file can reference images without mixing them into the shared
//! workspace root. The folder is shared with the environment in the legacy
//! layout, so a guest process can replace any entry with a symlink; every
//! lookup refuses symlinks and keeps writes inside the bundle.

use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use chrono::Local;

use crate::util::format::format_bytes;
use crate::util::paths::{atomic_write, clean_path};

pub const WORKSPACE_README_DIR: &str = "README";
pub const WORKSPACE_README_FILE: &str = "README.md";
pub const WORKSPACE_README_IMAGES_DIR: &str = "images";
pub const MAX_WORKSPACE_README_BYTES: u64 = 512 * 1024;
pub const MAX_WORKSPACE_README_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

fn too_large_message() -> String {
    format!(
        "{WORKSPACE_README_FILE} is larger than {}.",
        format_bytes(MAX_WORKSPACE_README_BYTES as i64)
    )
}

fn image_too_large_message() -> String {
    format!(
        "The pasted image is larger than {}.",
        format_bytes(MAX_WORKSPACE_README_IMAGE_BYTES as i64)
    )
}

fn symlink_message(path: &Path) -> String {
    format!(
        "Refusing to touch the symlinked {} at {}.",
        WORKSPACE_README_FILE,
        path.display()
    )
}

fn symlink_dir_message(path: &Path) -> String {
    format!(
        "Refusing to use the symlinked folder at {}.",
        path.display()
    )
}

fn not_a_dir_message(path: &Path) -> String {
    format!("{} is not a directory.", path.display())
}

/// Environment root that owns the `README/` folder.
///
/// Home-layout environments mount `<env>/home` as the shared workspace, so the
/// bundle sits beside it. Legacy environments mount `<env>` itself.
fn readme_root(workspace_path: &str, is_home_layout: bool) -> Result<PathBuf, String> {
    let workspace = clean_path(workspace_path.trim());
    if workspace.is_empty() {
        return Err("Select an environment before opening its README.".to_string());
    }
    if !is_home_layout {
        return Ok(PathBuf::from(workspace));
    }
    let parent = Path::new(&workspace)
        .parent()
        .filter(|path| !path.as_os_str().is_empty() && *path != Path::new("/"))
        .ok_or_else(|| "Could not locate the environment folder for its README.".to_string())?;
    Ok(parent.to_path_buf())
}

/// Host path of the `README/` bundle folder.
pub fn workspace_readme_dir(workspace_path: &str, is_home_layout: bool) -> Result<PathBuf, String> {
    Ok(readme_root(workspace_path, is_home_layout)?.join(WORKSPACE_README_DIR))
}

/// Host path of `README/README.md`.
pub fn workspace_readme_path(
    workspace_path: &str,
    is_home_layout: bool,
) -> Result<PathBuf, String> {
    Ok(workspace_readme_dir(workspace_path, is_home_layout)?.join(WORKSPACE_README_FILE))
}

fn check_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(symlink_dir_message(dir)),
        Ok(metadata) if !metadata.is_dir() => Err(not_a_dir_message(dir)),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("Could not inspect {}: {err}", dir.display())),
    }
}

fn ensure_dir(dir: &Path) -> Result<(), String> {
    check_dir(dir)?;
    fs::create_dir_all(dir).map_err(|err| format!("Could not create {}: {err}", dir.display()))?;
    // Re-check after creation so a link planted in between is still refused.
    check_dir(dir)
}

/// Ensures `<env>/README/` exists and returns it.
pub fn ensure_workspace_readme_dir(
    workspace_path: &str,
    is_home_layout: bool,
) -> Result<PathBuf, String> {
    let dir = workspace_readme_dir(workspace_path, is_home_layout)?;
    ensure_dir(&dir)?;
    Ok(dir)
}

/// Reads `README/README.md`; a missing file is an empty document.
pub fn read_workspace_readme(workspace_path: &str, is_home_layout: bool) -> Result<String, String> {
    let path =
        ensure_workspace_readme_dir(workspace_path, is_home_layout)?.join(WORKSPACE_README_FILE);
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(symlink_message(&path));
            }
            if !metadata.is_file() {
                return Err(format!("{} is not a regular file.", path.display()));
            }
            if metadata.len() > MAX_WORKSPACE_README_BYTES {
                return Err(too_large_message());
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(String::new()),
        Err(err) => return Err(format!("Could not inspect {}: {err}", path.display())),
    }

    // `O_NOFOLLOW` closes the window between the check above and the open; a
    // guest process must not be able to swap the file for a symlink.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|err| format!("Could not read {}: {err}", path.display()))?;
    let metadata = file
        .metadata()
        .map_err(|err| format!("Could not inspect {}: {err}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file.", path.display()));
    }
    if metadata.len() > MAX_WORKSPACE_README_BYTES {
        return Err(too_large_message());
    }

    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_WORKSPACE_README_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Could not read {}: {err}", path.display()))?;
    if bytes.len() as u64 > MAX_WORKSPACE_README_BYTES {
        return Err(too_large_message());
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8 text.", path.display()))
}

/// Atomically replaces `README/README.md` with `content`.
pub fn save_workspace_readme(
    workspace_path: &str,
    is_home_layout: bool,
    content: &str,
) -> Result<(), String> {
    let path =
        ensure_workspace_readme_dir(workspace_path, is_home_layout)?.join(WORKSPACE_README_FILE);
    if content.len() as u64 > MAX_WORKSPACE_README_BYTES {
        return Err(too_large_message());
    }
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(symlink_message(&path));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(format!("{} is not a regular file.", path.display()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(format!("Could not inspect {}: {err}", path.display())),
    }

    // The rename in `atomic_write` replaces the directory entry, so even a
    // symlink created after the check cannot redirect the write.
    atomic_write(&path, content.as_bytes()).map_err(String::from)
}

/// Relative paths of the image files inside `README/images/`, sorted.
///
/// Only regular files are listed, so the preview never asks Qt to open a
/// symlink or a directory as an image.
pub fn list_workspace_readme_images(workspace_path: &str, is_home_layout: bool) -> Vec<String> {
    let Ok(dir) = workspace_readme_dir(workspace_path, is_home_layout) else {
        return Vec::new();
    };
    let images_dir = dir.join(WORKSPACE_README_IMAGES_DIR);
    let Ok(entries) = fs::read_dir(&images_dir) else {
        return Vec::new();
    };
    let mut images = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !is_image_file_name(&name) {
            continue;
        }
        images.push(format!("{WORKSPACE_README_IMAGES_DIR}/{name}"));
    }
    images.sort();
    images
}

fn is_image_file_name(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp"
    )
}

/// Saves a pasted PNG under `README/images/` and returns its Markdown-relative
/// path such as `images/paste-20261209-120000.png`.
pub fn paste_workspace_readme_image(
    workspace_path: &str,
    is_home_layout: bool,
    png_bytes: &[u8],
) -> Result<String, String> {
    if png_bytes.is_empty() {
        return Err("The pasted image is empty.".to_string());
    }
    if png_bytes.len() as u64 > MAX_WORKSPACE_README_IMAGE_BYTES {
        return Err(image_too_large_message());
    }

    let images_dir = ensure_workspace_readme_dir(workspace_path, is_home_layout)?
        .join(WORKSPACE_README_IMAGES_DIR);
    ensure_dir(&images_dir)?;

    let stamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut file_name = format!("paste-{stamp}.png");
    let mut suffix = 2u32;
    while images_dir.join(&file_name).exists() {
        file_name = format!("paste-{stamp}-{suffix}.png");
        suffix += 1;
    }

    atomic_write(&images_dir.join(&file_name), png_bytes).map_err(String::from)?;
    Ok(format!("{WORKSPACE_README_IMAGES_DIR}/{file_name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        let unique = format!(
            "aibox-readme-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        );
        let path = std::env::temp_dir().join(unique);
        fs::create_dir_all(&path).expect("create temp root");
        path
    }

    #[test]
    fn legacy_workspace_keeps_the_bundle_inside_it() {
        let workspace = temp_root("legacy");
        let path = workspace.to_string_lossy().into_owned();

        assert_eq!(read_workspace_readme(&path, false).unwrap(), "");
        assert!(workspace.join(WORKSPACE_README_DIR).is_dir());
        save_workspace_readme(&path, false, "# AIBox\n\nShared notes.\n").unwrap();
        assert_eq!(
            read_workspace_readme(&path, false).unwrap(),
            "# AIBox\n\nShared notes.\n"
        );
        assert_eq!(
            fs::read_to_string(
                workspace
                    .join(WORKSPACE_README_DIR)
                    .join(WORKSPACE_README_FILE)
            )
            .unwrap(),
            "# AIBox\n\nShared notes.\n"
        );

        fs::remove_dir_all(&workspace).unwrap();
    }

    #[test]
    fn home_layout_places_the_bundle_beside_home_and_root() {
        let environment = temp_root("home-layout");
        let workspace = environment.join("home");
        fs::create_dir_all(&workspace).unwrap();
        let path = workspace.to_string_lossy().into_owned();

        save_workspace_readme(&path, true, "# Home\n").unwrap();
        assert_eq!(
            fs::read_to_string(environment.join("README/README.md")).unwrap(),
            "# Home\n"
        );
        assert!(!workspace.join("README").exists());

        fs::remove_dir_all(&environment).unwrap();
    }

    #[test]
    fn empty_workspace_and_oversized_documents_are_rejected() {
        assert!(workspace_readme_path("", false).is_err());
        assert!(read_workspace_readme("  ", false).is_err());

        let workspace = temp_root("oversized");
        let path = workspace.to_string_lossy().into_owned();
        let readme = workspace.join("README/README.md");
        fs::create_dir_all(readme.parent().unwrap()).unwrap();
        fs::write(&readme, [0xff, 0xfe]).unwrap();
        let err = read_workspace_readme(&path, false).unwrap_err();
        assert!(err.contains("UTF-8"), "unexpected error: {err}");

        let oversized = "a".repeat(MAX_WORKSPACE_README_BYTES as usize + 1);
        assert!(save_workspace_readme(&path, false, &oversized).is_err());

        fs::write(&readme, &oversized).unwrap();
        let err = read_workspace_readme(&path, false).unwrap_err();
        assert!(err.contains("larger than"), "unexpected error: {err}");

        fs::remove_dir_all(&workspace).unwrap();
    }

    #[test]
    fn symlinked_bundle_and_readme_are_neither_read_nor_overwritten() {
        let workspace = temp_root("symlink");
        let target = workspace.join("host-secret");
        fs::write(&target, "secret").unwrap();
        let readme = workspace.join("README/README.md");
        fs::create_dir_all(readme.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &readme).unwrap();
        let path = workspace.to_string_lossy().into_owned();

        let err = read_workspace_readme(&path, false).unwrap_err();
        assert!(err.contains("symlinked"), "unexpected error: {err}");
        let err = save_workspace_readme(&path, false, "overwrite").unwrap_err();
        assert!(err.contains("symlinked"), "unexpected error: {err}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "secret");

        fs::remove_dir_all(&workspace).unwrap();
    }

    #[test]
    fn pasted_images_live_inside_the_bundle_and_refuse_symlinked_dirs() {
        let workspace = temp_root("paste");
        let path = workspace.to_string_lossy().into_owned();

        let relative = paste_workspace_readme_image(&path, false, b"\x89PNG\r\n").unwrap();
        assert!(
            relative.starts_with("images/"),
            "unexpected path: {relative}"
        );
        let host_path = workspace.join(WORKSPACE_README_DIR).join(&relative);
        assert_eq!(fs::read(&host_path).unwrap(), b"\x89PNG\r\n");

        // Only regular image files are exposed to the preview.
        let images_dir = workspace
            .join(WORKSPACE_README_DIR)
            .join(WORKSPACE_README_IMAGES_DIR);
        fs::write(images_dir.join("notes.txt"), "text").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", images_dir.join("linked.png")).unwrap();
        assert_eq!(
            list_workspace_readme_images(&path, false),
            vec![relative.clone()]
        );

        assert!(paste_workspace_readme_image(&path, false, &[]).is_err());
        assert!(paste_workspace_readme_image(
            &path,
            false,
            &vec![b'a'; MAX_WORKSPACE_README_IMAGE_BYTES as usize + 1]
        )
        .is_err());

        // A guest process can replace `images/` with a host link in the legacy
        // layout; the paste must refuse it instead of writing through it.
        let outside = workspace.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let images = workspace
            .join(WORKSPACE_README_DIR)
            .join(WORKSPACE_README_IMAGES_DIR);
        fs::remove_dir_all(&images).unwrap();
        std::os::unix::fs::symlink(&outside, &images).unwrap();
        let err = paste_workspace_readme_image(&path, false, b"png").unwrap_err();
        assert!(err.contains("symlinked"), "unexpected error: {err}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);

        fs::remove_dir_all(&workspace).unwrap();
    }
}
