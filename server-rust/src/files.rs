//! The files of a run: what the client sends, and which names are allowed.

use serde::Deserialize;

const MAX_FILES: usize = 50;
pub const MAX_TOTAL_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFile {
    pub path: String,
    #[serde(default)]
    pub content: String,
    /// Whether this is the file to run.
    #[serde(default)]
    pub to_be_exec: bool,
}

impl SourceFile {
    pub fn name(&self) -> &str {
        &self.path[self.folder().len()..]
    }

    /// Everything up to the name: `a/b/` for `a/b/c.py`, and nothing for `c.py`.
    pub fn folder(&self) -> &str {
        &self.path[..self.path.rfind('/').map_or(0, |slash| slash + 1)]
    }

    pub fn extension(&self) -> &str {
        self.name()
            .rsplit_once('.')
            .map_or("", |(_, extension)| extension)
    }
}

/// Check the files before they go anywhere near a container.
/// The error is shown to the user as it is.
pub fn validate(files: &[SourceFile]) -> Result<(), String> {
    if files.len() > MAX_FILES {
        return Err(format!(
            "Too many files: {} (max: {MAX_FILES})",
            files.len()
        ));
    }
    for file in files {
        validate_path(&file.path)?;
    }
    let total: usize = files.iter().map(|file| file.content.len()).sum();
    if total > MAX_TOTAL_BYTES {
        return Err(format!(
            "Total file size exceeds maximum ({total} bytes, max: {MAX_TOTAL_BYTES})"
        ));
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-/".contains(c);
    if path.is_empty() || !path.chars().all(allowed) {
        return Err(format!(
            "Invalid file path '{path}': contains disallowed characters"
        ));
    }
    if path.contains("..") {
        return Err(format!(
            "Invalid file path '{path}': contains forbidden pattern '..'"
        ));
    }
    if path.starts_with('/') {
        return Err("Invalid file path: absolute paths are not allowed".to_owned());
    }
    // It would be read as an option by the program that runs the file.
    if path.starts_with('-') {
        return Err(format!(
            "Invalid file path '{path}': must not start with '-'"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> SourceFile {
        SourceFile {
            path: path.into(),
            content: content.into(),
            to_be_exec: false,
        }
    }

    #[test]
    fn accepts_normal_names() {
        let files = ["main.py", "src/util_2.py", "data-1.csv", ".hidden"].map(|p| file(p, "x"));
        assert_eq!(validate(&files), Ok(()));
    }

    #[test]
    fn rejects_names_that_could_escape_or_inject() {
        for path in [
            "",
            "../a.py",
            "a/../../b",
            "/etc/passwd",
            "a b.py",
            "a;ls",
            "$(id).py",
            "a\0b",
            "\\a",
            "-c",
        ] {
            assert!(validate(&[file(path, "")]).is_err(), "{path:?}");
        }
    }

    #[test]
    fn limits_the_number_and_total_size_of_files() {
        let many: Vec<_> = (0..=MAX_FILES)
            .map(|i| file(&format!("f{i}"), ""))
            .collect();
        assert!(validate(&many).is_err());
        assert!(validate(&many[1..]).is_ok());

        let half = "x".repeat(MAX_TOTAL_BYTES / 2);
        assert!(validate(&[file("a", &half), file("b", &half)]).is_ok());
        assert!(validate(&[file("a", &half), file("b", &half), file("c", "x")]).is_err());
    }

    #[test]
    fn splits_paths() {
        let parts = |path| {
            let file = file(path, "");
            [file.folder(), file.name(), file.extension()].map(str::to_owned)
        };
        assert_eq!(parts("a/b.c/d.tar.gz"), ["a/b.c/", "d.tar.gz", "gz"]);
        assert_eq!(parts("Makefile"), ["", "Makefile", ""]);
    }

    #[test]
    fn reads_what_the_client_sends() {
        let json = r#"{"name":"main.py","path":"main.py","content":"print(1)","toBeExec":true}"#;
        let file: SourceFile = serde_json::from_str(json).unwrap();
        assert_eq!((file.path.as_str(), file.to_be_exec), ("main.py", true));
    }
}
