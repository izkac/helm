//! The locked libc binding is not unconditionally available on musl/uclibc.
//! A libc-internal musl_v1_2_3 cfg does not propagate to this crate. Enable a
//! native adapter for such builds only after explicitly verifying the binding.
use super::*;

impl FolderIdentityPort for OsFolderIdentity {
    fn capture(
        &self,
        _: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError> {
        if cancel.is_cancelled() {
            return Err(IdentityError::Cancelled);
        }
        Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::NoReuseGuard,
        ))
    }

    fn resolve(
        &self,
        _: &Path,
        _: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError> {
        Ok(if cancel.is_cancelled() {
            IdentityResolution::Cancelled
        } else if budget.is_expired() {
            IdentityResolution::TimedOut
        } else {
            IdentityResolution::Unsupported(IdentityUnsupported::NoReuseGuard)
        })
    }
}
