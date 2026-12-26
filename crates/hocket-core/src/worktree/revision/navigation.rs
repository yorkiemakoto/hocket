use std::borrow::Cow;

use gix::bstr::BStr;
use gix::revision::plumbing::spec::{self, parse::delegate as git};
use gix::Result;

// Use gix for negation, ranges and parent selectors. We resolve the anchor
// separately with Repository::rev_parse.
#[derive(Default)]
pub(super) struct Navigation {
    pub steps: Vec<Step>,
    pub unsupported: bool,
}

pub(super) enum Step {
    RequireTag,
    Peel,
    Traverse(git::Traversal),
    Search(String, bool),
}

impl Navigation {
    pub(super) fn parse(revision: &str) -> Option<Self> {
        let mut nav = Self::default();
        let input = quote_searches(revision)?;
        spec::parse(input.as_ref().into(), &mut nav).ok()?;
        Some(nav)
    }
}

// Git passes the bytes between ^{/ and the closing } directly to regcomp.
// gix first unescapes braces and backslashes in a peel expression. Quote
// those characters for that one parsing layer, leaving :/ searches alone.
fn quote_searches(revision: &str) -> Option<Cow<'_, str>> {
    if revision.starts_with(":/") || !revision.contains("^{/") {
        return Some(Cow::Borrowed(revision));
    }
    let mut parts = revision.split("^{");
    let mut quoted = String::with_capacity(revision.len());
    quoted.push_str(parts.next()?);
    for part in parts {
        quoted.push_str("^{");
        // Git peels from the right. Braces inside a pattern (including
        // character classes and repetition counts) need not be balanced.
        if let Some(search) = part.strip_prefix('/') {
            let (pattern, suffix) = search.rsplit_once('}')?;
            quoted.push('/');
            for ch in pattern.chars() {
                if matches!(ch, '\\' | '{' | '}') {
                    quoted.push('\\');
                }
                quoted.push(ch);
            }
            quoted.push('}');
            quoted.push_str(suffix);
        } else {
            quoted.push_str(part);
        }
    }
    Some(Cow::Owned(quoted))
}

impl git::Navigate for Navigation {
    fn traverse(&mut self, kind: git::Traversal) -> Result {
        self.steps.push(Step::Traverse(kind));
        Ok(())
    }

    fn find(&mut self, pattern: &BStr, negated: bool) -> Result {
        self.steps.push(Step::Search(pattern.to_string(), negated));
        Ok(())
    }

    fn peel_until(&mut self, kind: git::PeelTo<'_>) -> Result {
        use git::PeelTo;
        match kind {
            PeelTo::ObjectKind(gix::object::Kind::Tag) => self.steps.push(Step::RequireTag),
            PeelTo::ObjectKind(gix::object::Kind::Commit) | PeelTo::RecursiveTagObject => {
                self.steps.push(Step::Peel)
            }
            PeelTo::ValidObject => {}
            _ => self.unsupported = true,
        }
        Ok(())
    }

    fn index_lookup(&mut self, _: &BStr, _: u8) -> Result {
        self.unsupported = true;
        Ok(())
    }
}

impl git::Kind for Navigation {
    fn kind(&mut self, _: spec::Kind) -> Result {
        self.unsupported = true;
        Ok(())
    }
}

impl spec::parse::Delegate for Navigation {
    fn done(&mut self) -> Result {
        Ok(())
    }
}

// These tokens are all part of the anchor (e.g. HEAD@{0} or an abbreviated ID).
impl git::Revision for Navigation {
    fn find_ref(&mut self, _: &BStr) -> Result {
        Ok(())
    }

    fn disambiguate_prefix(
        &mut self,
        _: gix::hash::Prefix,
        _: Option<git::PrefixHint<'_>>,
    ) -> Result {
        Ok(())
    }

    fn reflog(&mut self, _: git::ReflogLookup) -> Result {
        Ok(())
    }

    fn nth_checked_out_branch(&mut self, _: usize) -> Result {
        Ok(())
    }

    fn sibling_branch(&mut self, _: git::SiblingBranch) -> Result {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_patterns_reach_the_matcher_verbatim() {
        for (rev, expected) in [
            (r"HEAD^{/count 中\{2\} now}", r"count 中\{2\} now"),
            (r"HEAD^{/fix \\[ token}", r"fix \\[ token"),
            (r"HEAD^{/fix [}] token}", "fix [}] token"),
            (r"HEAD^{/!!C:\\A}", r"!C:\\A"),
            (r":/count 中\{2\} now", r"count 中\{2\} now"),
            (r":/fix \\[ token", r"fix \\[ token"),
        ] {
            let nav = Navigation::parse(rev).unwrap();
            assert!(
                matches!(&nav.steps[..], [Step::Search(s, false)] if s == expected),
                "{rev}"
            );
        }
    }

    #[test]
    fn each_anchored_search_keeps_its_own_escapes_and_suffixes() {
        // The first search must close before the next peel operator.
        assert!(Navigation::parse("HEAD^{/bad^{/nested}}").is_none());
        let nav = Navigation::parse(r"HEAD^{commit}^{/!-x\{2\}}^1^{/a\\b}~2").unwrap();
        assert!(matches!(&nav.steps[..], [
            Step::Peel,
            Step::Search(first, true),
            Step::Traverse(git::Traversal::NthParent(1)),
            Step::Search(second, false),
            Step::Traverse(git::Traversal::NthAncestor(2)),
        ] if first == r"x\{2\}" && second == r"a\\b"));
    }
}
