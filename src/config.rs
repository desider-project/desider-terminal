//! Terminal configuration loaded from `~/.config/desider/desider-terminal.conf`.

use std::path::PathBuf;

pub const MIN_FONT_SIZE: i32 = 6;
pub const MAX_FONT_SIZE: i32 = 48;
pub const DEFAULT_FONT_SIZE: i32 = 12;
pub const DEFAULT_FONT_FAMILY: &str = "Monospace";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalConfig {
    pub font: String,
    pub font_size: i32,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            font: DEFAULT_FONT_FAMILY.to_string(),
            font_size: DEFAULT_FONT_SIZE,
        }
    }
}

pub fn config_path() -> PathBuf {
    desider::config::config_dir().join("desider-terminal.conf")
}

/// Load `desider-terminal.conf`, creating it with defaults if it does not exist.
pub fn load() -> TerminalConfig {
    let path = config_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        let cfg = TerminalConfig::default();
        write_default(&path, &cfg);
        return cfg;
    };
    parse(&text)
}

pub fn parse(text: &str) -> TerminalConfig {
    let mut cfg = TerminalConfig::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        match key {
            "font" if !value.is_empty() => cfg.font = value.to_string(),
            "font_size" => {
                if let Ok(size) = value.parse::<i32>() {
                    cfg.font_size = size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                }
            }
            _ => {}
        }
    }
    cfg
}

fn write_default(path: &PathBuf, cfg: &TerminalConfig) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = format!(
        "# desider-terminal configuration\n\
         font = {}\n\
         font_size = {}\n",
        cfg.font, cfg.font_size
    );
    let _ = std::fs::write(path, content);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_font_and_clamps_size() {
        let cfg = parse(
            "# comment\n\
             font = \"JetBrains Mono\"\n\
             font_size = 15\n",
        );
        assert_eq!(cfg.font, "JetBrains Mono");
        assert_eq!(cfg.font_size, 15);

        let clamped = parse("font_size = 200\n");
        assert_eq!(clamped.font_size, MAX_FONT_SIZE);
        assert_eq!(clamped.font, DEFAULT_FONT_FAMILY);
    }
}
