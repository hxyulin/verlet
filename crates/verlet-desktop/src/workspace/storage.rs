use super::*;
use std::{
    fs,
    io::{Read, Write},
    path::Component,
};
use tempfile::NamedTempFile;

const LIMIT: u64 = 2 * 1024 * 1024;

pub(crate) fn read(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    let mut file = fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(LIMIT + 1);
    file.read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Document exceeds 2 MiB".into());
    }
    Ok(text)
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(crate) fn relative_hint(document: &Path, recording: &Path) -> Option<String> {
    let root = directory(document).canonicalize().ok()?;
    let file = recording.canonicalize().ok()?;
    Some(
        file.strip_prefix(root)
            .ok()?
            .to_str()?
            .replace(std::path::MAIN_SEPARATOR, "/"),
    )
}

impl Loaded {
    #[cfg(test)]
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let text = read(&path)?;
        Self::parse(path, text)
    }

    pub(super) fn parse(path: PathBuf, text: String) -> Result<Self, String> {
        let file = File::parse(&text)?;
        Ok(Self { path, text, file })
    }

    pub fn suggested_recording(&self) -> Option<PathBuf> {
        self.suggested_path(self.file.sources[0].recording.as_ref()?)
    }

    pub fn suggested_path(&self, hint: &str) -> Option<PathBuf> {
        resolve(&self.path, hint)
    }
}

/// A file named by a relative hint, if it stays inside the document's directory.
pub(crate) fn resolve(document: &Path, hint: &str) -> Option<PathBuf> {
    let hint = Path::new(hint);
    if !hint
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let root = directory(document).canonicalize().ok()?;
    let path = root.join(hint).canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

impl Snapshot {
    pub(super) fn save(
        self,
        path: PathBuf,
        previous: Option<Loaded>,
    ) -> Result<(Self, Loaded), String> {
        // A restored, untitled layout has a base path for resolving files.
        // Even if Save As picks that exact path, we never opened it for writing.
        let previous = previous.filter(|prior| !prior.text.is_empty());
        let mut text = String::new();
        if let Some(prior) = &previous {
            // Keep comments in source order when normalizing hand-written TOML.
            // A '#' in a quoted field or multiline extension is data.
            let input = toml_parser::Source::new(&prior.text);
            for token in input
                .lex()
                .filter(|t| t.kind() == toml_parser::lexer::TokenKind::Comment)
            {
                if let Some(comment) = input.get(token.span()) {
                    text.push_str(comment.as_str());
                    text.push('\n');
                }
            }
        }
        text.push_str(&toml::to_string_pretty(&self.file).map_err(|e| e.to_string())?);
        if text.len() as u64 > LIMIT {
            return Err("Document exceeds 2 MiB".into());
        }
        let mut file = File::parse(&text)?;
        // Preserve explicitly located files in this tab without writing absolute paths.
        file.sources[0].hardware = self.file.sources[0].hardware.clone();
        if let Some(prior) = previous.as_ref().filter(|f| f.path == path) {
            write(&path, &text, Some((&prior.text, "Workspace")))?;
        } else {
            save_copy(&path, &text)?;
        }
        Ok((self, Loaded { path, text, file }))
    }
}

pub(crate) fn save_copy(path: &Path, text: &str) -> Result<(), String> {
    write(path, text, None)
}

/// Replaces a document this session opened or wrote, unless it changed on disk.
pub(crate) fn replace(path: &Path, text: &str, opened: &str, kind: &str) -> Result<(), String> {
    write(path, text, Some((opened, kind)))
}

fn write(path: &Path, text: &str, previous: Option<(&str, &str)>) -> Result<(), String> {
    let mut temp = NamedTempFile::new_in(directory(path)).map_err(|e| e.to_string())?;
    temp.write_all(text.as_bytes())
        .and_then(|_| temp.flush())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if let Some((opened, kind)) = previous {
        if read(path).as_deref() != Ok(opened) {
            return Err(format!("{kind} changed on disk. Reload it or save a copy."));
        }
        temp.persist(path).map_err(|e| e.error.to_string())?;
    } else {
        temp.persist_noclobber(path)
            .map_err(|e| format!("Choose a new file name. {}", e.error))?;
    }
    Ok(())
}
