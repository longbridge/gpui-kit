//! What the system runs, rather than shows, when asked to open it.

use std::path::Path;

/// Files that start code through the application that opens them, on any
/// platform with that application installed.
const PROGRAMS: &[&str] = &["jar", "jnlp"];

#[cfg(target_os = "macos")]
const PLATFORM_PROGRAMS: &[&str] = &[
    "action", "app", "command", "fileloc", "inetloc", "mpkg", "pkg", "prefpane", "terminal",
    "tool", "workflow",
];

/// What `AssocIsDangerous` leaves out because it is only a program with its
/// interpreter or installer present.
#[cfg(target_os = "windows")]
const PLATFORM_PROGRAMS: &[&str] = &[
    "appinstaller",
    "application",
    "appref-ms",
    "appx",
    "appxbundle",
    "msix",
    "msixbundle",
    "py",
    "pyw",
    "pyz",
    "pyzw",
    "rb",
    "rbw",
];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const PLATFORM_PROGRAMS: &[&str] = &["appimage", "desktop", "run"];

/// Whether opening `path` with the system's opener may run it.
///
/// Asked of the path as named and of what it resolves to: an opener chooses by
/// the name it is given, and a link is free to name a program anything.
pub(crate) fn runs_when_opened(path: &Path) -> bool {
    // A path that no longer resolves is not known to be harmless.
    std::fs::canonicalize(path).map_or(true, |resolved| is_program(path) || is_program(&resolved))
}

fn is_program(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    if let Some(extension) = &extension
        && (PROGRAMS.contains(&extension.as_str())
            || PLATFORM_PROGRAMS.contains(&extension.as_str())
            || system_runs(extension))
    {
        return true;
    }
    is_program_by_content(path, extension.is_some())
}

/// Windows' own list of types that are not safe to open unasked, and the types
/// this machine's `PATHEXT` runs by name.
#[cfg(target_os = "windows")]
fn system_runs(extension: &str) -> bool {
    let dotted = format!(".{extension}");
    let on_path = std::env::var("PATHEXT").is_ok_and(|list| {
        list.split(';')
            .any(|listed| listed.trim().eq_ignore_ascii_case(&dotted))
    });
    // SAFETY: the string is null-terminated and outlives the call.
    on_path
        || unsafe {
            windows::Win32::UI::Shell::AssocIsDangerous(&windows::core::HSTRING::from(dotted))
        }
        .as_bool()
}

#[cfg(not(target_os = "windows"))]
fn system_runs(_: &str) -> bool {
    false
}

/// macOS runs a bundle by what is in it, and an executable file without an
/// extension in Terminal. An executable bit on `notes.txt`, which volumes
/// without permissions set on everything, runs nothing.
#[cfg(target_os = "macos")]
fn is_program_by_content(path: &Path, has_extension: bool) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::metadata(path).is_ok_and(|metadata| {
        if metadata.is_dir() {
            path.join("Contents/MacOS").is_dir()
        } else {
            !has_extension && metadata.permissions().mode() & 0o111 != 0
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn is_program_by_content(_: &Path, _: bool) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_told_from_documents() {
        let directory =
            std::env::temp_dir().join(format!("gpui-shell-launch-{}", std::process::id()));
        std::fs::create_dir_all(directory.join("folder")).unwrap();
        let programs: &[&str] = if cfg!(target_os = "windows") {
            &["a.bat", "a.CMD", "a.exe", "a.lnk", "a.js", "a.msi", "a.jar"]
        } else if cfg!(target_os = "macos") {
            &["a.command", "a.TOOL", "a.app", "a.terminal", "a.jar"]
        } else {
            &["a.desktop", "a.AppImage", "a.jar"]
        };
        for name in programs {
            std::fs::write(directory.join(name), "").unwrap();
            assert!(runs_when_opened(&directory.join(name)), "{name} runs");
        }
        for name in ["a.txt", "a.pdf", "a.png", "README"] {
            std::fs::write(directory.join(name), "").unwrap();
            assert!(!runs_when_opened(&directory.join(name)), "{name} is shown");
        }
        assert!(!runs_when_opened(&directory.join("folder")));

        #[cfg(unix)]
        {
            let link = directory.join("harmless.txt");
            std::os::unix::fs::symlink(directory.join(programs[0]), &link).unwrap();
            assert!(runs_when_opened(&link), "a link to a program runs");
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for (name, runs) in [("README", true), ("a.txt", false)] {
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(directory.join(name), mode).unwrap();
                assert_eq!(runs_when_opened(&directory.join(name)), runs, "{name}");
            }
            std::fs::create_dir_all(directory.join("Bundle/Contents/MacOS")).unwrap();
            assert!(runs_when_opened(&directory.join("Bundle")));
        }
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
