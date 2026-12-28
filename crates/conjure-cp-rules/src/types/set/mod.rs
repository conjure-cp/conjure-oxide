mod explicit;
mod horizontal;
mod occurrence;
mod packed;

pub use explicit::SetExplicit;
pub(crate) use horizontal::defer_set_lowering;
pub use occurrence::SetOccurrence;
pub use packed::SetPacked;
