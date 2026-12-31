//! Адрес, по которому посредник `music-theory-tutor-mcp` находит открытое окно.

/// Именованный канал Windows. У каждого пользователя компьютера свой.
pub fn name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!(r"\\.\pipe\music-theory-tutor-{user}")
}
