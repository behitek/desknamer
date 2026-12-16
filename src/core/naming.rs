//! Naming rules — mirrors SpaceNamer's behaviour.
//!
//! * The menu bar shows `emoji + name`; names longer than 20 characters are
//!   shortened (the site: "Names longer than 20 characters are shortened").
//! * Names: 1..60 chars, control characters stripped, whitespace collapsed.
//! * Emoji: short field (<= 8 chars, covers ZWJ sequences like 🧑‍💻).

pub const MENUBAR_MAX_NAME_LEN: usize = 20; // like SpaceNamer
pub const NAME_MAX_LEN: usize = 60;
pub const EMOJI_MAX_LEN: usize = 8;
pub const DEFAULT_NAME_PREFIX: &str = "Desktop ";

/// The palette SpaceNamer's marketing uses — kept as the panel's presets.
pub const PRESET_EMOJIS: &[&str] = &[
    "📬", "💻", "🗂️", "🏠", "🧾", "🔬", "🎧", "📚", "🧬", "📝", "🎓", "💼", "💬", "🌐", "🐛",
    "📟", "🎨", "🏢", "🌲", "🧪", "🛠️", "📊", "🎬", "🎮", "✈️", "🍜", "☕", "🔒",
];

/// Shorten `name` to `max_len` chars, appending an ellipsis when cut.
pub fn truncate_for_menubar(name: &str, max_len: usize) -> String {
    let name = name.trim();
    if name.chars().count() <= max_len {
        return name.to_string();
    }
    if max_len == 0 {
        return String::new();
    }
    let cut: String = name.chars().take(max_len.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Normalise user-typed names: strip control chars, collapse spaces, clamp.
pub fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(NAME_MAX_LEN).collect();
    // trim trailing whitespace introduced by clamping
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Keep the emoji field short; reject plain-ASCII "emoji" like `abc`.
pub fn sanitize_emoji(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Allow anything with at least one non-ASCII char (emoji, symbols, flags).
    if trimmed.chars().all(|c| c.is_ascii()) {
        return String::new();
    }
    trimmed.chars().take(EMOJI_MAX_LEN).collect()
}

pub fn is_valid_emoji(raw: &str) -> bool {
    !sanitize_emoji(raw).is_empty()
}

/// Fallback name for a desktop that was never renamed (0-based index).
pub fn default_name(index: u32) -> String {
    format!("{}{}", DEFAULT_NAME_PREFIX, index + 1)
}

/// Compose the always-visible menu-bar label, e.g. `📬 Email`.
pub fn menubar_label(name: &str, emoji: &str, max_len: usize) -> String {
    let name = truncate_for_menubar(name, max_len);
    let emoji = sanitize_emoji(emoji);
    if !emoji.is_empty() {
        format!("{} {}", emoji, name).trim().to_string()
    } else if name.is_empty() {
        "DeskNamer".to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_matches_site_rule() {
        // "Names longer than 20 characters are shortened"
        let long = "Q3 budget spreadsheet final";
        let t = truncate_for_menubar(long, MENUBAR_MAX_NAME_LEN);
        assert_eq!(t.chars().count(), MENUBAR_MAX_NAME_LEN);
        assert!(t.ends_with('…'));
        assert_eq!(truncate_for_menubar("Email", 20), "Email");
        assert_eq!(truncate_for_menubar("  spaced  ", 20), "spaced");
    }

    #[test]
    fn truncation_is_char_safe() {
        // multibyte chars must not be sliced mid-codepoint
        let t = truncate_for_menubar("🎧 Music for coding sessions", 20);
        assert!(t.chars().all(|c| !c.is_control()));
        assert!(t.chars().count() <= 21); // 19 chars + ellipsis
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(sanitize_name("  Client   work\u{7f}"), "Client work");
        assert_eq!(sanitize_name(&"a".repeat(100)).chars().count(), NAME_MAX_LEN);
        assert_eq!(sanitize_name(""), "");
    }

    #[test]
    fn emoji_rules() {
        assert_eq!(sanitize_emoji("🗂️"), "🗂️");
        assert_eq!(sanitize_emoji("abc"), ""); // ASCII is not an emoji
        assert_eq!(sanitize_emoji(""), "");
        assert_eq!(sanitize_emoji("🧑‍💻extra"), "🧑‍💻extra".chars().take(EMOJI_MAX_LEN).collect::<String>());
        assert!(is_valid_emoji("💻"));
        assert!(!is_valid_emoji("x"));
    }

    #[test]
    fn label_composition() {
        assert_eq!(menubar_label("Email", "📬", 20), "📬 Email");
        assert_eq!(menubar_label("Email", "", 20), "Email");
        assert_eq!(menubar_label("", "", 20), "DeskNamer");
        let long_label = menubar_label("Client work — Acme Corp", "🗂️", 20);
        assert!(long_label.starts_with("🗂️ "));
        assert_eq!(long_label.chars().count(), 2 + 20); // emoji + space + 20
    }

    #[test]
    fn default_names() {
        assert_eq!(default_name(0), "Desktop 1");
        assert_eq!(default_name(4), "Desktop 5");
    }
}
