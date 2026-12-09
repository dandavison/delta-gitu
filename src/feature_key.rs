//! The key of a feature, command, view or agent prompt (`feature-key`): one key, written as a
//! single character or as `bind` writes keys, such as `ctrl+p`.

use crossterm::event::{KeyCode, KeyModifiers};
use serde::{Deserialize, Deserializer, de};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureKey {
    pub modifiers: KeyModifiers,
    pub code: KeyCode,
}

impl From<char> for FeatureKey {
    fn from(c: char) -> Self {
        Self {
            modifiers: KeyModifiers::NONE,
            code: KeyCode::Char(c),
        }
    }
}

impl PartialEq<char> for FeatureKey {
    fn eq(&self, c: &char) -> bool {
        self.char() == Some(*c)
    }
}

impl FeatureKey {
    /// `input` as a feature key: a single character is that key, whatever it is, and anything
    /// else must be one key as `bind` writes keys.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut chars = input.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Ok(c.into());
        }
        match crate::key_parser::parse_config_keys(input) {
            Ok(("", keys)) if keys.len() == 1 => Ok(Self {
                modifiers: keys[0].0,
                code: keys[0].1,
            }),
            _ => Err(format!(
                "`{input}` is not one key, written as a character or as bind writes keys"
            )),
        }
    }

    /// The key as the TUI receives it, for matching against key bindings.
    pub fn events(&self) -> Vec<(KeyModifiers, KeyCode)> {
        vec![(self.modifiers, self.code)]
    }

    /// The character, for a key with no modifiers that is one.
    pub fn char(&self) -> Option<char> {
        match (self.modifiers, self.code) {
            (KeyModifiers::NONE, KeyCode::Char(c)) => Some(c),
            _ => None,
        }
    }
}

/// As [`FeatureKey::parse`] reads it.
impl fmt::Display for FeatureKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(c) = self.char() {
            return write!(f, "{c}");
        }
        for (modifier, name) in [
            (KeyModifiers::CONTROL, "ctrl"),
            (KeyModifiers::ALT, "alt"),
            (KeyModifiers::SHIFT, "shift"),
            (KeyModifiers::SUPER, "super"),
            (KeyModifiers::HYPER, "hyper"),
            (KeyModifiers::META, "meta"),
        ] {
            if self.modifiers.contains(modifier) {
                write!(f, "{name}+")?;
            }
        }
        match self.code {
            KeyCode::Char(' ') => write!(f, "space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::F(n) => write!(f, "f{n}"),
            KeyCode::Backspace => write!(f, "backspace"),
            KeyCode::Enter => write!(f, "enter"),
            KeyCode::Left => write!(f, "left"),
            KeyCode::Right => write!(f, "right"),
            KeyCode::Up => write!(f, "up"),
            KeyCode::Down => write!(f, "down"),
            KeyCode::Home => write!(f, "home"),
            KeyCode::End => write!(f, "end"),
            KeyCode::PageUp => write!(f, "pageup"),
            KeyCode::PageDown => write!(f, "pagedown"),
            KeyCode::Tab => write!(f, "tab"),
            KeyCode::BackTab => write!(f, "backtab"),
            KeyCode::Delete => write!(f, "delete"),
            KeyCode::Insert => write!(f, "insert"),
            KeyCode::Esc => write!(f, "esc"),
            KeyCode::CapsLock => write!(f, "capslock"),
            code => write!(f, "{code:?}"),
        }
    }
}

impl<'de> Deserialize<'de> for FeatureKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let input = String::deserialize(deserializer)?;
        Self::parse(&input).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_key_reads_as_it_is_written() {
        for written in [
            "e",
            "+",
            "<",
            " ",
            "ctrl+p",
            "alt+enter",
            "ctrl+alt+x",
            "f5",
        ] {
            assert_eq!(FeatureKey::parse(written).unwrap().to_string(), written);
        }
    }

    #[test]
    fn a_feature_key_is_one_key() {
        assert!(FeatureKey::parse("gr").is_err());
        assert!(FeatureKey::parse("ctrl+a+b").is_err());
        assert!(FeatureKey::parse("").is_err());
    }
}
