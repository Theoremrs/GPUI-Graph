//! Query parser and scope chip handling (§5.1, §5.2, §5.3).
//! Pure string parsing: never invokes a shell or Git revision parser.

use serde::{Deserialize, Serialize};

use super::{OidFormat, SearchKind, SourceDescriptor};

/// Scope filter chip parsed from `type:`, `repo:`, or `path:`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScopeChip {
    Type(String),
    Repo(String),
    Path(String),
}

impl ScopeChip {
    /// Reconstructs the canonical query prefix text for this chip.
    pub fn as_query_fragment(&self) -> String {
        let (prefix, value) = match self {
            Self::Type(v) => ("type", v.as_str()),
            Self::Repo(v) => ("repo", v.as_str()),
            Self::Path(v) => ("path", v.as_str()),
        };
        if value.contains(char::is_whitespace) {
            format!("{prefix}:\"{value}\"")
        } else {
            format!("{prefix}:{value}")
        }
    }
}

/// A parsed plain term or quoted phrase, preserving exact display spelling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryToken {
    pub display: String,
    pub normalized: String,
    pub quoted: bool,
    pub hash_number: Option<u64>,
    pub bare_number: Option<u64>,
    pub is_hex_prefix: bool,
}

impl QueryToken {
    fn from_raw(display: String, quoted: bool) -> Self {
        let normalized = display.to_ascii_lowercase();
        let hash_number = if !quoted {
            normalized
                .strip_prefix('#')
                .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|rest| rest.parse::<u64>().ok())
        } else {
            None
        };
        let bare_number = if !quoted
            && !normalized.is_empty()
            && normalized.bytes().all(|b| b.is_ascii_digit())
        {
            normalized.parse::<u64>().ok()
        } else {
            None
        };
        let is_hex_prefix =
            !quoted && normalized.len() >= 4 && normalized.bytes().all(|b| b.is_ascii_hexdigit());
        Self {
            display,
            normalized,
            quoted,
            hash_number,
            bare_number,
            is_hex_prefix,
        }
    }

    /// True if this token is a valid hex OID or prefix for `format` (at least 4 hex chars).
    pub fn is_valid_hex_for(&self, format: OidFormat) -> bool {
        self.is_hex_prefix && self.normalized.len() <= format.hex_len()
    }

    /// True if this token is a full-length hex OID for `format`.
    pub fn is_full_oid_for(&self, format: OidFormat) -> bool {
        self.is_hex_prefix && self.normalized.len() == format.hex_len()
    }
}

/// Structured query parsed from user input, preserving exact display spelling.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ParsedQuery {
    pub raw: String,
    pub chips: Vec<ScopeChip>,
    pub tokens: Vec<QueryToken>,
    pub text: String,
    pub text_normalized: String,
}

impl ParsedQuery {
    /// Parses plain terms, quoted phrases, and optional `type:`, `repo:`, and `path:` filters.
    /// Unknown `prefix:value` pairs stay intact as plain text tokens.
    pub fn parse(raw: &str) -> Self {
        let mut chips = Vec::new();
        let mut tokens = Vec::new();
        let mut chars = raw.char_indices().peekable();

        while let Some(&(start, ch)) = chars.peek() {
            if ch.is_whitespace() {
                chars.next();
                continue;
            }
            if ch == '"' {
                chars.next();
                let mut phrase = String::new();
                for (_, c) in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    phrase.push(c);
                }
                if !phrase.is_empty() {
                    tokens.push(QueryToken::from_raw(phrase, true));
                }
                continue;
            }

            // Read until whitespace, allowing a quoted value right after a known filter prefix.
            let mut end = start;
            let mut saw_colon = None;
            while let Some(&(idx, c)) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                if c == ':' && saw_colon.is_none() {
                    saw_colon = Some(idx);
                    chars.next();
                    end = idx + c.len_utf8();
                    if let Some(&(_, '"')) = chars.peek() {
                        // Quoted filter value like `path:"crates/git ui"`
                        chars.next();
                        let mut val = String::new();
                        for (_, qc) in chars.by_ref() {
                            if qc == '"' {
                                break;
                            }
                            val.push(qc);
                        }
                        let prefix = &raw[start..idx];
                        if let Some(chip) = parse_scope_chip(prefix, &val) {
                            chips.push(chip);
                        } else {
                            tokens.push(QueryToken::from_raw(format!("{prefix}:{val}"), false));
                        }
                        saw_colon = None;
                        end = usize::MAX;
                        break;
                    }
                    continue;
                }
                chars.next();
                end = idx + c.len_utf8();
            }

            if end == usize::MAX {
                continue;
            }

            let word = &raw[start..end];
            if let Some(colon_idx) = saw_colon {
                let prefix = &raw[start..colon_idx];
                let val = &raw[colon_idx + 1..end];
                if let Some(chip) = parse_scope_chip(prefix, val) {
                    chips.push(chip);
                    continue;
                }
            }

            if !word.is_empty() {
                tokens.push(QueryToken::from_raw(word.to_string(), false));
            }
        }

        let text = tokens
            .iter()
            .map(|t| t.display.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let text_normalized = text.to_ascii_lowercase();

        Self {
            raw: raw.to_string(),
            chips,
            tokens,
            text,
            text_normalized,
        }
    }

    /// True if there are neither scope filters nor search tokens.
    pub fn is_empty(&self) -> bool {
        self.chips.is_empty() && self.tokens.is_empty()
    }

    /// Rebuilds the query text with the first matching `chip` removed, preserving exact display spelling.
    pub fn without_chip(&self, chip: &ScopeChip) -> String {
        let mut removed = false;
        let mut parts = Vec::with_capacity(self.chips.len() + self.tokens.len());
        for existing in &self.chips {
            if !removed && existing == chip {
                removed = true;
                continue;
            }
            parts.push(existing.as_query_fragment());
        }
        for token in &self.tokens {
            if token.quoted {
                parts.push(format!("\"{}\"", token.display));
            } else {
                parts.push(token.display.clone());
            }
        }
        parts.join(" ")
    }

    pub fn type_filters(&self) -> impl Iterator<Item = &str> {
        self.chips.iter().filter_map(|c| match c {
            ScopeChip::Type(v) => Some(v.as_str()),
            _ => None,
        })
    }

    pub fn repo_filters(&self) -> impl Iterator<Item = &str> {
        self.chips.iter().filter_map(|c| match c {
            ScopeChip::Repo(v) => Some(v.as_str()),
            _ => None,
        })
    }

    pub fn path_filters(&self) -> impl Iterator<Item = &str> {
        self.chips.iter().filter_map(|c| match c {
            ScopeChip::Path(v) => Some(v.as_str()),
            _ => None,
        })
    }

    pub fn has_path_filters(&self) -> bool {
        self.chips.iter().any(|c| matches!(c, ScopeChip::Path(_)))
    }

    /// Checks all `repo:` scope chips against `source`.
    /// Matches repository name, source ID, or source label (case-insensitive).
    pub fn matches_repo(&self, source: &SourceDescriptor) -> bool {
        for filter in self.repo_filters() {
            let needle = filter.to_ascii_lowercase();
            let repo_match = source
                .repository
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(&needle));
            let id_match = source.id.eq_ignore_ascii_case(&needle);
            let label_match = source.label.eq_ignore_ascii_case(&needle);
            if !(repo_match || id_match || label_match) {
                return false;
            }
        }
        true
    }

    /// Checks all `type:` scope chips against `kind`.
    pub fn matches_kind(&self, kind: &SearchKind) -> bool {
        let mut any_type_filter = false;
        for filter in self.type_filters() {
            any_type_filter = true;
            if kind.matches_type_filter(&filter.to_ascii_lowercase()) {
                return true;
            }
        }
        !any_type_filter
    }

    /// Checks all `path:` scope chips as literal path prefixes against an object's known paths.
    pub fn matches_path_filters(&self, paths: &[String]) -> bool {
        for prefix in self.path_filters() {
            let clean = prefix.strip_prefix("./").unwrap_or(prefix);
            if !paths.iter().any(|p| {
                p.starts_with(clean) || p.strip_prefix("./").unwrap_or(p).starts_with(clean)
            }) {
                return false;
            }
        }
        true
    }

    /// Checks a single path against all `path:` scope chips as literal path prefixes.
    pub fn matches_single_path(&self, path: &str) -> bool {
        let clean_path = path.strip_prefix("./").unwrap_or(path);
        for prefix in self.path_filters() {
            let clean = prefix.strip_prefix("./").unwrap_or(prefix);
            if !(path.starts_with(clean) || clean_path.starts_with(clean)) {
                return false;
            }
        }
        true
    }
}

fn parse_scope_chip(prefix: &str, value: &str) -> Option<ScopeChip> {
    if value.is_empty() {
        return None;
    }
    if prefix.eq_ignore_ascii_case("type") {
        Some(ScopeChip::Type(value.to_string()))
    } else if prefix.eq_ignore_ascii_case("repo") {
        Some(ScopeChip::Repo(value.to_string()))
    } else if prefix.eq_ignore_ascii_case("path") {
        Some(ScopeChip::Path(value.to_string()))
    } else {
        None
    }
}
