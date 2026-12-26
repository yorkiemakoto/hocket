use super::{invalid_revision, Result};

pub(super) struct MessagePattern(regex::bytes::Regex);

pub(super) fn with_pattern<T>(
    pattern: &str,
    revision: &str,
    search: impl FnOnce(&MessagePattern) -> Result<T>,
) -> Result<T> {
    if pattern.contains("(?") {
        return Err(invalid_revision(revision));
    }
    let compiled = regex::bytes::RegexBuilder::new(pattern)
        .dot_matches_new_line(true)
        .build()
        .map_err(|_| invalid_revision(revision))?;
    search(&MessagePattern(compiled))
}

impl MessagePattern {
    pub(super) fn is_match(&self, message: &[u8]) -> Result<bool> {
        Ok(self.0.is_match(message))
    }
}

#[test]
fn fallback_preserves_literal_escapes_and_rejects_invalid_patterns() {
    let pattern = r"count 中\{2\} now";
    with_pattern(pattern, pattern, |p| {
        assert!(p.is_match("count 中{2} now".as_bytes())?);
        assert!(!p.is_match("count 中中 now".as_bytes())?);
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        with_pattern(r"\\[", r"HEAD^{/\\[}", |_| Ok(())),
        Err(crate::HocketError::InvalidSpec(_))
    ));
}
