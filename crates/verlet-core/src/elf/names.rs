use std::fmt::{self, Write};

use super::{Error, MAX_NAME};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    C,
    Cpp,
    Rust,
    Other(u16),
}

impl From<gimli::DwLang> for Language {
    fn from(lang: gimli::DwLang) -> Self {
        match lang {
            gimli::DW_LANG_C
            | gimli::DW_LANG_C89
            | gimli::DW_LANG_C99
            | gimli::DW_LANG_C11
            | gimli::DW_LANG_C17 => Self::C,
            gimli::DW_LANG_C_plus_plus
            | gimli::DW_LANG_C_plus_plus_03
            | gimli::DW_LANG_C_plus_plus_11
            | gimli::DW_LANG_C_plus_plus_14
            | gimli::DW_LANG_C_plus_plus_17
            | gimli::DW_LANG_C_plus_plus_20 => Self::Cpp,
            gimli::DW_LANG_Rust => Self::Rust,
            _ => Self::Other(lang.0),
        }
    }
}

/// Escape bytes only for display. Exact lookup always uses the original bytes.
pub fn escaped(bytes: &[u8]) -> String {
    let mut output = String::new();
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c.is_control() {
                output.extend(c.escape_default());
            } else {
                output.push(c);
            }
        }
        for byte in chunk.invalid() {
            write!(output, "\\x{byte:02x}").expect("writing hex digits to a String cannot fail");
        }
    }
    output
}

#[derive(Default)]
struct Limited(String);

impl fmt::Write for Limited {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > MAX_NAME - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.push_str(s);
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct Names {
    pub language: Option<Language>,
    pub linkage: Option<Vec<u8>>,
    /// Original debug spelling if the linker added a suffix.
    pub debug_linkage: Option<Vec<u8>>,
    pub(super) local: bool,
    pub source: Option<Vec<u8>>,
    pub scopes: Vec<Vec<u8>>,
    pub demangled: Option<String>,
    pub concise: Option<String>,
    /// The C++ spelling when it disagrees with the concise Rust spelling.
    pub alternative: Option<String>,
    pub(super) qualified: Option<String>,
}

impl Names {
    // Use the actual declaration name. Splitting a demangled string on "::"
    // also splits namespaces inside templates and Rust trait implementations.
    pub(super) fn display_root(&self) -> String {
        let full = self.display();
        if let Some(source) = &self.source {
            let name = escaped(source);
            if !name.is_empty() && full.strip_suffix(&name).is_some_and(|p| p.ends_with("::")) {
                return name;
            }
        }
        full
    }

    pub(super) fn object_name(&self) -> Option<&[u8]> {
        self.linkage
            .as_deref()
            .or_else(|| self.source.as_deref().filter(|_| !self.local))
    }

    pub(super) fn qualify(&mut self) -> Result<(), Error> {
        if let Some(name) = &self.source {
            let mut path = Vec::new();
            for scope in &self.scopes {
                path.extend_from_slice(scope);
                path.extend_from_slice(b"::");
            }
            path.extend_from_slice(name);
            if path.len() > MAX_NAME {
                return Err(Error::Limit);
            }
            self.qualified = String::from_utf8(path).ok();
        }
        Ok(())
    }

    pub(super) fn render(&mut self) -> Result<(), Error> {
        self.qualify()?;
        let Some(raw) = self
            .debug_linkage
            .as_ref()
            .or(self.linkage.as_ref())
            .and_then(|b| str::from_utf8(b).ok())
        else {
            return Ok(());
        };
        if matches!(self.language, None | Some(Language::Rust))
            && let Ok(symbol) = rustc_demangle::try_demangle(raw)
        {
            let mut full = Limited::default();
            let mut concise = Limited::default();
            write!(full, "{symbol}").map_err(|_| Error::Limit)?;
            write!(concise, "{symbol:#}").map_err(|_| Error::Limit)?;
            self.demangled = Some(full.0);
            self.concise = Some(concise.0);
        }
        if matches!(self.language, None | Some(Language::Cpp))
            && let Ok(symbol) = cpp_demangle::Symbol::new(raw.as_bytes())
        {
            let mut cpp = Limited::default();
            if symbol
                .structured_demangle(&mut cpp, &Default::default())
                .is_err()
            {
                return Ok(());
            }
            if let Some(rust) = &self.concise {
                if *rust != cpp.0 {
                    self.alternative = Some(cpp.0);
                }
            } else {
                self.demangled = Some(cpp.0);
            }
        }
        Ok(())
    }

    pub fn display(&self) -> String {
        let name = self
            .concise
            .as_ref()
            .or(self.demangled.as_ref())
            .or(self.qualified.as_ref());
        let mut text = escaped(
            name.map(|s| s.as_bytes())
                .or(self.linkage.as_deref())
                .or(self.source.as_deref())
                .unwrap_or(b"<unnamed>"),
        );
        if let Some(other) = &self.alternative {
            text.push_str(" / ");
            text.push_str(&escaped(other.as_bytes()));
        }
        text
    }

    pub(super) fn qualified_names(&self) -> impl Iterator<Item = &str> {
        let fallback = self.qualified.is_none() && self.demangled.is_none();
        self.qualified
            .iter()
            .filter(|_| !self.scopes.iter().any(|s| s == b"<unknown function>"))
            .chain(&self.demangled)
            .chain(&self.concise)
            .map(String::as_str)
            .chain(
                self.linkage
                    .as_deref()
                    .filter(|_| fallback)
                    .and_then(|b| str::from_utf8(b).ok()),
            )
    }

    pub(super) fn matches(&self, substring: &str) -> bool {
        self.matches_with(|s| s.contains(substring))
    }

    fn matches_with(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.qualified_names()
            .chain(self.alternative.as_deref())
            .any(&matches)
            || [
                self.linkage.as_deref(),
                self.debug_linkage.as_deref(),
                self.source.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|b| matches(&escaped(b)))
    }

    /// Match a lowercase browser query against every spelling, including linkage.
    pub fn matches_lowercase(&self, query: &str) -> bool {
        self.matches_with(|s| s.to_lowercase().contains(query))
    }
}
