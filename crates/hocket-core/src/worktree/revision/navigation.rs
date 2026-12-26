use gix::bstr::BStr;
use gix::revision::plumbing::spec::{self, parse::delegate as git};
use gix::Result;

// Let Git's revision grammar handle escaping, negation, ranges and parent
// selectors. We resolve the anchor separately with Repository::rev_parse.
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
