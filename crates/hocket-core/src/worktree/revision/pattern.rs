use super::{invalid_revision, Result};

// Git searches the complete message with a POSIX extended regular expression
// without REG_NEWLINE. In particular, '.' also matches a newline.
#[cfg(unix)]
mod posix {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::ptr;

    use nix::libc;

    use super::{invalid_revision, Result};
    use crate::HocketError;

    // Keep the compiled expression at a stable address. Only libc accesses
    // its opaque contents, and only successfully compiled patterns reach Drop.
    pub(crate) struct MessagePattern(Box<MaybeUninit<libc::regex_t>>);

    impl MessagePattern {
        pub(crate) fn compile(pattern: &str, revision: &str) -> Result<Self> {
            let text = CString::new(pattern).map_err(|_| invalid_revision(revision))?;
            let mut compiled = Box::<libc::regex_t>::new_uninit();
            // SAFETY: compiled is writable and correctly aligned. text is
            // NUL-terminated and lives throughout regcomp.
            let result = unsafe {
                libc::regcomp(
                    compiled.as_mut_ptr(),
                    text.as_ptr(),
                    libc::REG_EXTENDED | libc::REG_NOSUB,
                )
            };
            match result {
                0 => Ok(Self(compiled)),
                libc::REG_ESPACE => Err(HocketError::Worktree(
                    "out of memory compiling Git search".into(),
                )),
                _ => Err(invalid_revision(revision)),
            }
        }

        pub(crate) fn is_match(&self, message: &[u8]) -> Result<bool> {
            let text = CString::new(message)
                .map_err(|_| HocketError::Worktree("NUL in commit message".into()))?;
            // SAFETY: self owns a live compiled regex, text is NUL-terminated,
            // and REG_NOSUB with nmatch = 0 requires no output buffer.
            match unsafe { libc::regexec(self.0.as_ptr(), text.as_ptr(), 0, ptr::null_mut(), 0) } {
                0 => Ok(true),
                libc::REG_NOMATCH => Ok(false),
                code => Err(HocketError::Worktree(format!("Git search failed ({code})"))),
            }
        }
    }

    impl Drop for MessagePattern {
        fn drop(&mut self) {
            // SAFETY: regcomp succeeded and this is the sole owner.
            unsafe { libc::regfree(self.0.as_mut_ptr()) };
        }
    }
}

#[cfg(unix)]
pub(super) use posix::MessagePattern;

#[cfg(not(unix))]
pub(super) struct MessagePattern(regex::bytes::Regex);

#[cfg(not(unix))]
impl MessagePattern {
    pub(super) fn compile(pattern: &str, revision: &str) -> Result<Self> {
        if pattern.contains("(?") {
            return Err(invalid_revision(revision));
        }
        regex::bytes::RegexBuilder::new(pattern)
            .dot_matches_new_line(true)
            .build()
            .map(Self)
            .map_err(|_| invalid_revision(revision))
    }

    pub(super) fn is_match(&self, message: &[u8]) -> Result<bool> {
        Ok(self.0.is_match(message))
    }
}
