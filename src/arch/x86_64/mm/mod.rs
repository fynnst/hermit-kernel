pub(crate) mod paging;

#[cfg(feature = "user-mode")]
use memory_addresses::arch::x86_64::{PhysAddr, VirtAddr};
#[cfg(feature = "loadable-applications")]
pub use paging::clear_user_space;
#[cfg(feature = "processes")]
pub use paging::{create_new_root_page_table, drop_user_space};
#[cfg(feature = "loadable-applications")]
pub use x86_64::structures::paging::{PageSize, Size4KiB as BasePageSize};

#[cfg(feature = "user-mode")]
use crate::arch::mm::paging::{PageTableEntryFlags, PageTableEntryFlagsExt};
#[cfg(feature = "user-mode")]
use crate::mm::{FrameAlloc, PageAlloc, PageRangeAllocator};

// TODO Private TLS sections are never freed when a thread exits.
/// Allocates a private TLS region for a new user-space thread and returns its FS base.
// FIXME(ring0): Gated on "user-mode" because only the ring-3 thread path uses the
// TLS template. Lower to "loadable-applications" once threads can be spawned in ring 0.
#[cfg(feature = "user-mode")]
pub fn allocate_thread_tls(template: &crate::scheduler::task::TlsTemplate) -> u64 {
	use align_address::Align;
	use free_list::PageLayout;

	let tcb_size = size_of::<*mut ()>();
	let total = (template.size + tcb_size).align_up(BasePageSize::SIZE as usize);

	let virt_layout = PageLayout::from_size(total).unwrap();
	let virt_range = PageAlloc::allocate(virt_layout).unwrap();
	let virt_addr = VirtAddr::from(virt_range.start());

	let frame_layout = PageLayout::from_size(total).unwrap();
	let frame_range = FrameAlloc::allocate(frame_layout).unwrap();
	let phys_addr = PhysAddr::from(frame_range.start());

	// FIXME(ring0): Without the USER bit once this is lowered to "loadable-applications".
	let mut flags = PageTableEntryFlags::normal();
	flags.user();
	paging::map::<BasePageSize>(
		virt_addr,
		phys_addr,
		total / BasePageSize::SIZE as usize,
		flags,
	);

	unsafe {
		virt_addr
			.as_mut_ptr::<u8>()
			.copy_from_nonoverlapping(template.init.as_ptr(), template.init.len());
		virt_addr
			.as_mut_ptr::<u8>()
			.add(template.init.len())
			.write_bytes(0, total - template.init.len());
		// TLS Variant II: the thread pointer follows the TLS data and stores its own address.
		let thread_ptr = virt_addr.as_u64() + template.size as u64;
		let tcb_ptr: *mut u64 = core::ptr::with_exposed_provenance_mut(thread_ptr as usize);
		tcb_ptr.write(thread_ptr);
		thread_ptr
	}
}
