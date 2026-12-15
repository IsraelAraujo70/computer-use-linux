//! macOS platform layer. `lib.rs` mounts `ax_tree` and `diagnostics` under
//! the module names the server uses on Linux (`atspi_tree_impl`,
//! `diagnostics_impl`), so one server and one tool contract serve both.

pub(crate) mod ax_tree;
pub(crate) mod cursor;
pub(crate) mod diagnostics;
pub(crate) mod focus_guard;
pub(crate) mod input;
pub(crate) mod screenshot;
