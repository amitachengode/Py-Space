//! Terminal styling helpers — colors are emitted only when the console
//! supports them (console crate auto-detects non-TTY/piped output).

/// Green marker symbol (e.g. `+`) — callers wrap it in plain `[`/`]`.
pub fn ok(text: impl AsRef<str>) -> String {
    console::style(text.as_ref()).green().to_string()
}

/// Red marker symbol (e.g. `-`) — callers wrap it in plain `[`/`]`.
pub fn err(text: impl AsRef<str>) -> String {
    console::style(text.as_ref()).red().to_string()
}
