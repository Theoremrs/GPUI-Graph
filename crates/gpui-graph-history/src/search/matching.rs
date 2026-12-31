//! Pure deterministic matching, ranking, tokenization, and unambiguous OID prefix helpers (§5).

use std::collections::BTreeMap;

use super::query::{ParsedQuery, QueryToken};
use super::{FieldStrength, MatchRank, MatchTier, OidFormat};

/// Result of scoring a candidate against a [`ParsedQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchOutcome {
    pub rank: MatchRank,
    pub reason: String,
}

/// Computes the shortest unique lowercase hex prefix (at least `min_len`, capped at OID length)
/// for every OID in `oids`.
pub fn unambiguous_oid_prefixes(oids: &[&str], min_len: usize) -> BTreeMap<String, String> {
    let mut sorted: Vec<String> = oids.iter().map(|s| s.to_ascii_lowercase()).collect();
    sorted.sort();
    sorted.dedup();

    let mut out = BTreeMap::new();
    for (idx, oid) in sorted.iter().enumerate() {
        let mut need = min_len.min(oid.len());
        if idx > 0 {
            let prev = &sorted[idx - 1];
            let common = common_prefix_len(oid, prev);
            if common < oid.len() {
                need = need.max(common + 1);
            } else {
                need = oid.len();
            }
        }
        if idx + 1 < sorted.len() {
            let next = &sorted[idx + 1];
            let common = common_prefix_len(oid, next);
            if common < oid.len() {
                need = need.max(common + 1);
            } else {
                need = oid.len();
            }
        }
        let len = need.min(oid.len());
        out.insert(oid.clone(), oid[..len].to_string());
    }
    out
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// Splits already-lowercased text into searchable alphanumeric words.
pub(crate) fn split_words(lower: &str) -> impl Iterator<Item = &str> {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// Extracts unique normalized tokens for inverted indexing (words plus intact basename/identifier tokens).
pub(crate) fn extract_index_tokens(lower: &str) -> Vec<String> {
    let mut tokens: Vec<String> = split_words(lower).map(str::to_string).collect();
    for part in lower.split_whitespace() {
        let trimmed = part.trim_matches(|c: char| {
            matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\'' | '.')
        });
        if !trimmed.is_empty() && trimmed.len() <= 64 {
            tokens.push(trimmed.to_string());
            if let Some(after_hash) = trimmed.strip_prefix('#')
                && !after_hash.is_empty()
            {
                tokens.push(after_hash.to_string());
            }
        }
    }
    tokens.sort();
    tokens.dedup();
    tokens
}

/// Pre-normalized text fields for generic scoring of a candidate object.
pub(crate) struct CandidateFields<'a> {
    /// Scoped object key in lowercase (e.g. `"commit:9bf75d..."`, `"pr:63322"`, `"machine:mac-mini"`).
    pub key_lower: &'a str,
    /// Optional full lowercase hex OID.
    pub oid_lower: Option<&'a str>,
    /// OID format for hex prefix validation.
    pub oid_format: OidFormat,
    /// Optional primary forge number (e.g. `Some(63322)` for `pr:63322` or `issue:61299`).
    pub forge_number: Option<u64>,
    /// Human label for forge number match reason (e.g. `"PR #63322"` or `"Issue #61299"`).
    pub forge_label: Option<&'a str>,
    /// Exact identifier aliases (lowercase) such as ref names, short ref names, or unqualified IDs.
    pub exact_identifiers: &'a [&'a str],
    /// Primary display fields (lowercase): title, label, git subject, path, basename, etc.
    pub primary_fields: &'a [(&'a str, &'a str)],
    /// Secondary fields (lowercase): message body, summary, excerpt, author, context, source URL, etc.
    pub secondary_fields: &'a [(&'a str, &'a str)],
    /// Optional path basename (lowercase) for exact basename promotion (`git_graph.rs`).
    pub path_basename: Option<&'a str>,
    /// Optional full path (lowercase) for exact path promotion.
    pub full_path: Option<&'a str>,
}

/// Evaluates a candidate against `query`, returning the strongest deterministic [`MatchOutcome`]
/// or `None` if the candidate does not match every required query token.
pub(crate) fn score_candidate(
    query: &ParsedQuery,
    fields: &CandidateFields<'_>,
) -> Option<MatchOutcome> {
    // Filter-only query (e.g. `type:commit` or `path:crates/git_ui/src/git_graph.rs`).
    if query.tokens.is_empty() {
        if let Some(full_path) = fields.full_path {
            for pf in query.path_filters() {
                let clean = pf.strip_prefix("./").unwrap_or(pf);
                if full_path == clean.to_ascii_lowercase() {
                    return Some(MatchOutcome {
                        rank: MatchRank::new(
                            MatchTier::ExactQualifiedId,
                            FieldStrength::Primary,
                            0,
                        ),
                        reason: format!("Exact path {pf}"),
                    });
                }
            }
        }
        let reason = query
            .chips
            .first()
            .map(|c| format!("Matched filter {}", c.as_query_fragment()))
            .unwrap_or_else(|| "Matched filter".into());
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Secondary, 5),
            reason,
        });
    }

    // Single-token exact qualified identity / full OID / identifier fast-paths.
    if query.tokens.len() == 1 {
        let tok = &query.tokens[0];
        if !tok.quoted {
            if tok.normalized == fields.key_lower {
                return Some(MatchOutcome {
                    rank: MatchRank::new(MatchTier::ExactQualifiedId, FieldStrength::Primary, 0),
                    reason: format!("Exact ID {}", tok.display),
                });
            }
            if let Some(oid) = fields.oid_lower {
                if tok.is_full_oid_for(fields.oid_format) && tok.normalized == oid {
                    return Some(MatchOutcome {
                        rank: MatchRank::new(
                            MatchTier::ExactQualifiedId,
                            FieldStrength::Primary,
                            0,
                        ),
                        reason: format!("Full OID {}", &oid[..oid.len().min(7)]),
                    });
                }
                if tok.is_valid_hex_for(fields.oid_format) && oid.starts_with(&tok.normalized) {
                    return Some(MatchOutcome {
                        rank: MatchRank::new(MatchTier::Identifier, FieldStrength::Primary, 0),
                        reason: format!("OID prefix {}", tok.display),
                    });
                }
            }
            if let Some(num) = fields.forge_number
                && (tok.hash_number == Some(num) || tok.bare_number == Some(num))
            {
                let reason = fields
                    .forge_label
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("#{num}"));
                return Some(MatchOutcome {
                    rank: MatchRank::new(MatchTier::Identifier, FieldStrength::Primary, 0),
                    reason,
                });
            }
            if fields
                .exact_identifiers
                .iter()
                .any(|id| *id == tok.normalized)
            {
                return Some(MatchOutcome {
                    rank: MatchRank::new(MatchTier::Identifier, FieldStrength::Primary, 1),
                    reason: format!("Exact identifier {}", tok.display),
                });
            }
        }
    }

    // Whole-query exact name or path match (applies to both single-word and multi-word queries
    // like `"Mac mini"`, `"Rebuild search index"`, `"Search engine"`, `"Street plan"`, `"git_graph.rs"`).
    if !query.text_normalized.is_empty() && query.tokens.iter().all(|t| !t.quoted) {
        if let Some(full_path) = fields.full_path
            && full_path == query.text_normalized
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 0),
                reason: format!("Exact path {}", query.text),
            });
        }
        if let Some(basename) = fields.path_basename
            && basename == query.text_normalized
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 1),
                reason: format!("Exact file name {}", query.text),
            });
        }
        for (field_name, value) in fields.primary_fields {
            if *value == query.text_normalized {
                return Some(MatchOutcome {
                    rank: MatchRank::new(MatchTier::ExactNameOrPath, FieldStrength::Primary, 0),
                    reason: format!("Exact {field_name} match"),
                });
            }
        }
    }

    // Check every query token (AND semantics across all tokens).
    let mut best_tier = MatchTier::ExactQualifiedId;
    let mut worst_tier = MatchTier::ExactQualifiedId;
    let mut any_secondary = false;
    let mut all_primary = true;
    let mut total_detail: u16 = 0;
    let mut first_reason: Option<String> = None;

    for tok in &query.tokens {
        let token_match = match_single_token(tok, fields)?;
        if token_match.rank.tier > worst_tier {
            worst_tier = token_match.rank.tier;
        }
        if token_match.rank.tier < best_tier {
            best_tier = token_match.rank.tier;
        }
        if token_match.rank.field == FieldStrength::Secondary {
            any_secondary = true;
            all_primary = false;
        }
        total_detail = total_detail.saturating_add(token_match.rank.detail);
        if first_reason.is_none() {
            first_reason = Some(token_match.reason);
        }
    }

    // Upgrade multi-token non-fuzzy matches when the full contiguous phrase appears verbatim.
    if worst_tier != MatchTier::Fuzzy && query.tokens.len() >= 2 {
        if let Some((field_name, _)) = fields
            .primary_fields
            .iter()
            .find(|(_, v)| v.contains(&query.text_normalized))
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::Phrase, FieldStrength::Primary, 0),
                reason: format!("Matched phrase in {field_name}"),
            });
        }
        if let Some((field_name, _)) = fields
            .secondary_fields
            .iter()
            .find(|(_, v)| v.contains(&query.text_normalized))
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::Phrase, FieldStrength::Secondary, 0),
                reason: format!("Matched phrase in {field_name}"),
            });
        }
    }

    // Quoted phrase match gets Phrase tier if no token dropped to Fuzzy.
    let final_tier = if worst_tier == MatchTier::Fuzzy {
        MatchTier::Fuzzy
    } else if query.tokens.iter().any(|t| t.quoted) || worst_tier <= MatchTier::Phrase {
        MatchTier::Phrase
    } else {
        MatchTier::PrefixOrToken
    };

    let final_field = if all_primary && !any_secondary {
        FieldStrength::Primary
    } else {
        FieldStrength::Secondary
    };

    Some(MatchOutcome {
        rank: MatchRank::new(final_tier, final_field, total_detail),
        reason: first_reason.unwrap_or_else(|| "Matched query".into()),
    })
}

fn match_single_token(tok: &QueryToken, fields: &CandidateFields<'_>) -> Option<MatchOutcome> {
    let needle = tok.normalized.as_str();
    if needle.is_empty() {
        return None;
    }

    // Quoted tokens require an exact contiguous substring match (never fuzzy).
    if tok.quoted {
        if let Some((name, _)) = fields
            .primary_fields
            .iter()
            .find(|(_, v)| v.contains(needle))
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::Phrase, FieldStrength::Primary, 0),
                reason: format!("Matched phrase \"{}\" in {name}", tok.display),
            });
        }
        if let Some((name, _)) = fields
            .secondary_fields
            .iter()
            .find(|(_, v)| v.contains(needle))
        {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::Phrase, FieldStrength::Secondary, 0),
                reason: format!("Matched phrase \"{}\" in {name}", tok.display),
            });
        }
        return None;
    }

    // Check OID prefix, key, and forge number inside multi-token queries too.
    if tok.normalized == fields.key_lower {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::ExactQualifiedId, FieldStrength::Primary, 0),
            reason: format!("Exact ID {}", tok.display),
        });
    }
    if let Some(oid) = fields.oid_lower
        && tok.is_valid_hex_for(fields.oid_format)
        && oid.starts_with(needle)
    {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::Identifier, FieldStrength::Primary, 0),
            reason: format!("OID prefix {}", tok.display),
        });
    }
    if let Some(num) = fields.forge_number
        && (tok.hash_number == Some(num) || tok.bare_number == Some(num))
    {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::Identifier, FieldStrength::Primary, 0),
            reason: fields
                .forge_label
                .map(str::to_string)
                .unwrap_or_else(|| format!("#{num}")),
        });
    }

    // Primary fields: whole word > word prefix > substring.
    if let Some((detail, name)) = best_text_match_in_fields(needle, fields.primary_fields) {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Primary, detail),
            reason: format!("Matched {} in {name}", tok.display),
        });
    }

    // Also allow `#123` to match `123` inside a commit subject (e.g. `(#63322)`) or key (`result:63322`).
    if let Some(num) = tok.hash_number {
        let num_str = num.to_string();
        if let Some((detail, name)) = best_text_match_in_fields(&num_str, fields.primary_fields) {
            return Some(MatchOutcome {
                rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Primary, detail + 2),
                reason: format!("Mentioned #{num} in {name}"),
            });
        }
        if let Some((detail, name)) = best_text_match_in_fields(&num_str, fields.secondary_fields) {
            return Some(MatchOutcome {
                rank: MatchRank::new(
                    MatchTier::PrefixOrToken,
                    FieldStrength::Secondary,
                    detail + 2,
                ),
                reason: format!("Mentioned #{num} in {name}"),
            });
        }
    }

    // Secondary fields: whole word > word prefix > substring.
    if let Some((detail, name)) = best_text_match_in_fields(needle, fields.secondary_fields) {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Secondary, detail),
            reason: format!("Matched {} in {name}", tok.display),
        });
    }

    // Non-OID key value match (e.g. `63322` matching `result:63322`, or `m1` matching `build:mac-mini/m1`).
    // OID-bearing keys MUST NOT bypass the >=4-char hex prefix rule (§5.2) via substring matching.
    if fields.oid_lower.is_none()
        && let Some((_, key_val)) = fields.key_lower.split_once(':')
        && key_val.contains(needle)
    {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::PrefixOrToken, FieldStrength::Secondary, 5),
            reason: format!("Matched key {}", fields.key_lower),
        });
    }

    // Conservative fuzzy match on primary fields only (never alters icons or creates evidence).
    if let Some((dist, name)) = best_fuzzy_word_match(needle, fields.primary_fields) {
        return Some(MatchOutcome {
            rank: MatchRank::new(MatchTier::Fuzzy, FieldStrength::Primary, dist),
            reason: format!("Fuzzy match {} in {name}", tok.display),
        });
    }

    None
}

fn best_text_match_in_fields<'a>(
    needle: &str,
    fields: &'a [(&'a str, &'a str)],
) -> Option<(u16, &'a str)> {
    let mut best: Option<(u16, &'a str)> = None;
    for &(name, value) in fields {
        if value.is_empty() || !value.contains(needle) {
            continue;
        }
        let detail = if split_words(value).any(|w| w == needle) {
            0
        } else if split_words(value).any(|w| w.starts_with(needle)) {
            1
        } else {
            2
        };
        if best.is_none_or(|(d, _)| detail < d) {
            best = Some((detail, name));
            if detail == 0 {
                break;
            }
        }
    }
    best
}

fn best_fuzzy_word_match<'a>(
    needle: &str,
    fields: &'a [(&'a str, &'a str)],
) -> Option<(u16, &'a str)> {
    if needle.len() < 4 || !needle.is_ascii() {
        return None;
    }
    let max_dist = if needle.len() >= 8 { 2 } else { 1 };
    let mut best: Option<(u16, &'a str)> = None;

    for &(name, value) in fields {
        for word in split_words(value) {
            if !word.is_ascii() || word.len().abs_diff(needle.len()) > max_dist {
                continue;
            }
            if max_dist == 1 {
                let nb = needle.as_bytes();
                let wb = word.as_bytes();
                // Require first char match or leading transposition to keep false positives near zero.
                let lead_ok = nb[0] == wb[0]
                    || (nb.len() >= 2 && wb.len() >= 2 && nb[0] == wb[1] && nb[1] == wb[0]);
                if !lead_ok {
                    continue;
                }
            }
            let dist = damerau_levenshtein(needle.as_bytes(), word.as_bytes(), max_dist);
            if dist <= max_dist && best.is_none_or(|(d, _)| (dist as u16) < d) {
                best = Some((dist as u16, name));
                if dist == 1 {
                    return best;
                }
            }
        }
    }
    best
}

/// Bounded optimal string alignment (Damerau-Levenshtein) distance on ASCII bytes.
/// Returns `max_dist + 1` early if the distance exceeds `max_dist`.
pub(crate) fn damerau_levenshtein(a: &[u8], b: &[u8], max_dist: usize) -> usize {
    let m = a.len();
    let n = b.len();
    if m.abs_diff(n) > max_dist {
        return max_dist + 1;
    }
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut prev2 = vec![0usize; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];

    for i in 1..=m {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if row_min > max_dist {
            return max_dist + 1;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }

    prev1[n]
}
