use std::io;

use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

/// Optional per-command ceilings. Unspecified resources inherit both limits.
#[derive(Clone, Copy, Debug, Default)]
pub struct CommandLimits {
    /// Maximum number of open file descriptors.
    pub nofile: Option<u64>,
    /// Maximum size of one regular file in bytes.
    pub fsize: Option<u64>,
    /// Process limit accounted against the real user ID.
    pub nproc: Option<u64>,
    /// Address space in bytes (Linux only).
    pub address_space: Option<u64>,
}

#[derive(Default)]
pub(super) struct PreparedLimits(Vec<(Resource, Rlimit)>);

impl PreparedLimits {
    pub(super) fn new(options: CommandLimits) -> io::Result<Self> {
        let mut limits = Self::default();
        limits.add(Resource::Nofile, options.nofile)?;
        limits.add(Resource::Fsize, options.fsize)?;
        limits.add(Resource::Nproc, options.nproc)?;
        #[cfg(target_os = "linux")]
        limits.add(Resource::As, options.address_space)?;
        #[cfg(not(target_os = "linux"))]
        if options.address_space.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "--rlimit-as requires Linux",
            ));
        }
        Ok(limits)
    }

    fn add(&mut self, resource: Resource, value: Option<u64>) -> io::Result<()> {
        let Some(value) = value else { return Ok(()) };
        if !(1..i64::MAX as u64).contains(&value) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid rlimit for {resource:?}, expected a positive finite limit"),
            ));
        }
        // Do the lookups in the parent. Never relax a stricter inherited limit.
        let inherited = getrlimit(resource);
        let lower = |old: Option<u64>| Some(old.unwrap_or(value).min(value));
        self.0.push((
            resource,
            Rlimit {
                current: lower(inherited.current),
                maximum: lower(inherited.maximum),
            },
        ));
        Ok(())
    }

    pub(super) fn install(&self, command: &mut tokio::process::Command) {
        if self.0.is_empty() {
            return;
        }
        let limits = self.0.clone();
        // SAFETY: only the forked child changes limits. The precomputed slice
        // needs no allocation, formatting, locks or runtime calls before exec.
        unsafe {
            command.pre_exec(move || {
                for &(resource, limit) in &limits {
                    setrlimit(resource, limit).map_err(io::Error::from)?;
                }
                Ok(())
            });
        }
    }
}
