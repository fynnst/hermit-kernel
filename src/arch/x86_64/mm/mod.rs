pub(crate) mod paging;

#[cfg(feature = "loadable-applications")]
pub use paging::clear_user_space;
#[cfg(feature = "processes")]
pub use paging::{create_new_root_page_table, drop_user_space};
#[cfg(feature = "loadable-applications")]
pub use x86_64::structures::paging::{PageSize, Size4KiB as BasePageSize};
