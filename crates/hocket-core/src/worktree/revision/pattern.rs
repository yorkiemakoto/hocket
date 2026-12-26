use super::{invalid_revision, Result};

// Git initializes LC_CTYPE from the environment. Rust normally leaves libc
// in the C locale, where e.g. '.' matches one byte instead of one character.
// Keep compilation, execution and cleanup in one synchronous thread scope.
pub(super) fn with_pattern<T>(
    pattern: &str,
    revision: &str,
    search: impl FnOnce(&MessagePattern) -> Result<T>,
) -> Result<T> {
    #[cfg(all(
        unix,
        not(any(target_os = "netbsd", target_os = "haiku", target_os = "nto"))
    ))]
    let _locale = locale::SearchLocale::enter()?;
    let compiled = MessagePattern::compile(pattern, revision)?;
    search(&compiled)
}

// libc doesn't expose uselocale on NetBSD, Haiku or QNX. Keep the existing
// POSIX matcher there without changing the process-wide locale.
#[cfg(all(
    unix,
    not(any(target_os = "netbsd", target_os = "haiku", target_os = "nto"))
))]
mod locale {
    use std::{ffi::CStr, io, ptr};

    use nix::libc;

    use super::Result;
    use crate::HocketError;

    pub(super) struct SearchLocale {
        current: libc::locale_t,
        previous: libc::locale_t,
    }

    fn new_locale(name: &CStr) -> io::Result<libc::locale_t> {
        // SAFETY: name is NUL-terminated. A null base requests a new locale.
        let locale =
            unsafe { libc::newlocale(libc::LC_CTYPE_MASK, name.as_ptr(), ptr::null_mut()) };
        if locale.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(locale)
        }
    }

    impl SearchLocale {
        pub(super) fn enter() -> Result<Self> {
            let error = |err| HocketError::Worktree(format!("Git search locale: {err}"));
            // The empty name selects LC_ALL/LC_CTYPE/LANG. Git stays in C
            // when the locale isn't installed. Keep other failures visible.
            let current = new_locale(c"")
                .or_else(|err| match err.raw_os_error() {
                    Some(libc::ENOENT | libc::EINVAL) => new_locale(c"C"),
                    // Darwin also reports EBADF for missing locale directories.
                    #[cfg(target_vendor = "apple")]
                    Some(libc::EBADF) => new_locale(c"C"),
                    _ => Err(err),
                })
                .map_err(error)?;
            // SAFETY: current remains live until Drop restores this thread.
            let previous = unsafe { libc::uselocale(current) };
            if previous.is_null() {
                let err = io::Error::last_os_error();
                // SAFETY: installation failed so no thread uses current.
                unsafe { libc::freelocale(current) };
                return Err(error(err));
            }
            Ok(Self { current, previous })
        }
    }

    impl Drop for SearchLocale {
        fn drop(&mut self) {
            // SAFETY: the raw handles keep this guard on the entering thread.
            // Only release the locale once it is no longer installed.
            unsafe {
                if !libc::uselocale(self.previous).is_null() {
                    libc::freelocale(self.current);
                }
            }
        }
    }

    #[test]
    fn search_restores_the_callers_thread_locale() {
        // SAFETY: a null argument queries the calling thread's locale.
        let current = || unsafe { libc::uselocale(ptr::null_mut()) };
        let original = current();
        {
            let _caller = SearchLocale::enter().unwrap();
            let caller = current();
            assert!(super::with_pattern(".", ":/.", |p| p.is_match(b"a")).unwrap());
            assert_eq!(current(), caller);
            assert!(super::with_pattern("[", ":/[", |_| Ok(())).is_err());
            assert_eq!(current(), caller);
            assert!(super::with_pattern(".", ":/.", |p| p.is_match(b"\0")).is_err());
            assert_eq!(current(), caller);
        }
        assert_eq!(current(), original);
    }
}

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
        pub(super) fn compile(pattern: &str, revision: &str) -> Result<Self> {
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
    fn compile(pattern: &str, revision: &str) -> Result<Self> {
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
