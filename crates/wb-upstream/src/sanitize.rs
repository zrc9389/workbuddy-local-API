use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementRule {
    pub needle: String,
    pub replacement: String,
}

/// A trusted override is inserted literally and never rescanned for other replacement rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptOverride {
    pub needle: String,
    pub trusted_text: String,
}

pub struct BodySanitizer {
    matcher: AhoCorasick,
    replacements: Vec<String>,
    overrides: Vec<PromptOverride>,
    max_output_bytes: usize,
}

impl BodySanitizer {
    pub fn new(
        rules: Vec<ReplacementRule>,
        overrides: Vec<PromptOverride>,
        max_output_bytes: usize,
    ) -> Result<Self, SanitizeError> {
        let patterns = rules
            .iter()
            .map(|rule| rule.needle.as_str())
            .chain(overrides.iter().map(|rule| rule.needle.as_str()))
            .collect::<Vec<_>>();
        if patterns.iter().any(|pattern| pattern.is_empty()) {
            return Err(SanitizeError::EmptyPattern);
        }
        let matcher = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&patterns)
            .map_err(|error| SanitizeError::Build(error.to_string()))?;
        let replacements = rules
            .iter()
            .map(|rule| rule.replacement.clone())
            .chain(overrides.iter().map(|rule| rule.trusted_text.clone()))
            .collect();
        Ok(Self {
            matcher,
            replacements,
            overrides,
            max_output_bytes,
        })
    }

    pub fn max_output_bytes(&self) -> usize {
        self.max_output_bytes
    }

    pub fn sanitize(&self, body: &[u8]) -> Result<Vec<u8>, SanitizeError> {
        let text = std::str::from_utf8(body).map_err(|_| SanitizeError::InvalidUtf8)?;
        let output = self.matcher.replace_all(text, &self.replacements);
        if output.len() > self.max_output_bytes {
            return Err(SanitizeError::OutputTooLarge {
                size: output.len(),
                limit: self.max_output_bytes,
            });
        }
        Ok(output.into_bytes())
    }

    pub fn overrides(&self) -> &[PromptOverride] {
        &self.overrides
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SanitizeError {
    #[error("replacement patterns must not be empty")]
    EmptyPattern,
    #[error("cannot build sanitizer: {0}")]
    Build(String),
    #[error("request body is not valid UTF-8")]
    InvalidUtf8,
    #[error("sanitized output is {size} bytes, exceeding the limit of {limit}")]
    OutputTooLarge { size: usize, limit: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_longest_match_and_keeps_trusted_insertions_literal() {
        let sanitizer = BodySanitizer::new(
            vec![
                ReplacementRule {
                    needle: "old".into(),
                    replacement: "new".into(),
                },
                ReplacementRule {
                    needle: "old prompt".into(),
                    replacement: "short".into(),
                },
            ],
            vec![PromptOverride {
                needle: "PROMPT_TOKEN".into(),
                trusted_text: "old prompt [trusted]".into(),
            }],
            256,
        )
        .unwrap();
        assert_eq!(
            sanitizer.sanitize(b"old prompt PROMPT_TOKEN").unwrap(),
            b"short old prompt [trusted]"
        );
    }

    #[test]
    fn rejects_bad_utf8_and_bounded_output_overflow() {
        let sanitizer = BodySanitizer::new(
            vec![ReplacementRule {
                needle: "x".into(),
                replacement: "long".into(),
            }],
            Vec::new(),
            3,
        )
        .unwrap();
        assert_eq!(sanitizer.sanitize(&[0xff]), Err(SanitizeError::InvalidUtf8));
        assert!(matches!(
            sanitizer.sanitize(b"x"),
            Err(SanitizeError::OutputTooLarge { .. })
        ));
    }
}
