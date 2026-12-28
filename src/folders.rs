//! Remembers where trimmed videos are saved, and names them.

use std::path::{Path, PathBuf};

/// A one-line text file, following the XDG convention for this kind of thing.
fn memory_file() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let state =
        absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(state.join("easy-video-cropper/save-folder"))
}

/// The folder last saved to, including in earlier runs.
pub fn recall() -> Option<PathBuf> {
    std::fs::read_to_string(memory_file()?)
        .ok()
        .map(PathBuf::from)
}

/// Failing to write this is harmless, so problems are ignored.
pub fn remember(folder: &Path) {
    if let (Some(file), Some(text)) = (memory_file(), folder.to_str())
        && let Some(parent) = file.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let _ = std::fs::write(file, text);
    }
}

/// "clip trimmed.mp4", or "clip trimmed 2.mp4" and so on if that is taken.
pub fn free_name(folder: &Path, stem: &str, extension: &str) -> String {
    (1..)
        .map(|n| match n {
            1 => format!("{stem} trimmed.{extension}"),
            n => format!("{stem} trimmed {n}.{extension}"),
        })
        .find(|name| !folder.join(name).exists())
        .expect("a folder can't hold every number")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_free_name() {
        let dir = std::env::temp_dir().join(format!("evc-test-{}-names", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = || free_name(&dir, "a", "mp4");
        assert_eq!(name(), "a trimmed.mp4");
        std::fs::write(dir.join(name()), "").unwrap();
        assert_eq!(name(), "a trimmed 2.mp4");
        std::fs::write(dir.join(name()), "").unwrap();
        assert_eq!(name(), "a trimmed 3.mp4");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
