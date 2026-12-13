//! Terminal styling helpers — colors are emitted only when the console
//! supports them (console crate auto-detects non-TTY/piped output).

/// Green `[+]`-style success marker text.
pub fn ok(text: impl AsRef<str>) -> String {
    console::style(text.as_ref()).green().to_string()
}

/// Red `[-]`-style failure/removal marker text.
pub fn err(text: impl AsRef<str>) -> String {
    console::style(text.as_ref()).red().to_string()
}
