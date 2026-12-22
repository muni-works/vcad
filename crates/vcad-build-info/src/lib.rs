//! Which commit a native vcad binary was built from, so a result can be traced
//! to the code that produced it.
//!
//! Only native binaries may depend on this. The checked-in kernel WASM must
//! build to the same bytes from the same source whatever the commit, so
//! nothing `vcad-kernel-wasm` links may use it (see `KERNEL_VERSION` there).

#![warn(missing_docs)]

/// Twelve hex digits of the commit, with `-dirty` if the sources had
/// uncommitted changes, or `unknown` when built without git metadata.
pub const COMMIT: &str = env!("VCAD_BUILD_COMMIT");

/// Version and commit, e.g. `0.11.0 (b276cc0cdd37)`.
pub const BUILD: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("VCAD_BUILD_COMMIT"),
    ")"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_is_a_sha_or_unknown() {
        let sha = COMMIT.strip_suffix("-dirty").unwrap_or(COMMIT);
        assert!(
            COMMIT == "unknown" || (sha.len() == 12 && sha.bytes().all(|b| b.is_ascii_hexdigit())),
            "{COMMIT}"
        );
        assert!(BUILD.starts_with(env!("CARGO_PKG_VERSION")) && BUILD.contains(COMMIT));
    }
}
