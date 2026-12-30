// FIXME(ring0): Imports of `sys_mmap`, see there.
#[cfg(feature = "user-mode")]
use core::ops::Bound;

#[cfg(not(target_arch = "x86_64"))]
use memory_addresses::VirtAddr;
#[cfg(target_arch = "x86_64")]
use x86_64::VirtAddr;

// FIXME(ring0): See `sys_mmap`.
#[cfg(feature = "user-mode")]
use crate::arch::kernel::core_local::core_scheduler;
// FIXME(ring0): See `sys_mmap`.
#[cfg(feature = "user-mode")]
use crate::errno::Errno;

/// A contiguous range of virtual addresses with uniform protection.
#[derive(Debug, Copy, Clone)]
pub struct VirtualMemoryArea {
	/// Inclusive start, page-aligned.
	pub start: VirtAddr,
	/// Exclusive end, page-aligned.
	pub end: VirtAddr,
	/// Protection bits the kernel must install when faulting in a page.
	pub prot: VirtualMemoryAreaProt,
	/// Description of the memory type
	#[allow(unused)]
	pub mem_type: MemoryType,
}

impl VirtualMemoryArea {
	pub fn new(
		start: VirtAddr,
		end: VirtAddr,
		prot: VirtualMemoryAreaProt,
		mem_type: MemoryType,
	) -> Self {
		Self {
			start,
			end,
			prot,
			mem_type,
		}
	}
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Debug, Copy, Clone)]
pub enum MemoryType {
	HEAP,
	STACK,
	CODE,
	TLS,
}

bitflags! {
	#[repr(transparent)]
	#[derive(Debug, Copy, Clone, Default)]
	pub struct VirtualMemoryAreaProt: u32 {
		/// Memory may not be accessed.
		const NONE = 0;
		/// Indicates that the memory region should be readable.
		const READ = 1 << 0;
		/// Indicates that the memory region should be writable.
		const WRITE = 1 << 1;
		/// Indicates that the memory region should be executable.
		const EXECUTE = 1 << 2;
	}
}

// FIXME(ring0): Only used by `sys_mmap`, see there.
#[cfg(feature = "user-mode")]
const HEAP_START_ADDR: VirtAddr = VirtAddr::new(0x0140_0000_0000);

/// Creates a new virtual memory mapping of the `size` specified with
/// protection bits specified in `prot_flags`.
// FIXME(ring0): Only reachable via the ring-3 syscall table for now. Lower to "loadable-applications" once ring-0 apps can call `sys_mmap`.
#[cfg(feature = "user-mode")]
#[hermit_macro::system(errno)]
#[unsafe(no_mangle)]
pub extern "C" fn sys_mmap(
	size: usize,
	prot_flags: VirtualMemoryAreaProt,
	ret: &mut *mut u8,
) -> i32 {
	if (*ret).is_null() {
		let current_task = core_scheduler().get_current_task();
		let current_task_borrowed = current_task.borrow();
		let mut guard = current_task_borrowed.vmas.write();

		if let Some((_, vma)) = guard
			.range((Bound::Unbounded, Bound::Included(HEAP_START_ADDR)))
			.next_back()
		{
			if vma.end < HEAP_START_ADDR {
				let new_vma = VirtualMemoryArea::new(
					HEAP_START_ADDR,
					HEAP_START_ADDR + size as u64,
					prot_flags,
					MemoryType::HEAP,
				);
				guard.insert(HEAP_START_ADDR, new_vma);
				*ret = HEAP_START_ADDR.as_mut_ptr();

				return 0;
			} else {
				error!("Unable to create heap");

				return -i32::from(Errno::Nomem);
			}
		}
	} else {
		// Extend the VMA that ends at the given address by `size` bytes.
		let addr = VirtAddr::from_ptr(*ret);
		let new_end = addr + size as u64;

		let current_task = core_scheduler().get_current_task();
		let current_task_borrowed = current_task.borrow();
		let mut guard = current_task_borrowed.vmas.write();

		// The predecessor's `end` must match `addr` exactly.
		let key = {
			let Some((key, vma)) = guard.range(..addr).next_back() else {
				return -i32::from(Errno::Inval);
			};
			if vma.end != addr {
				return -i32::from(Errno::Inval);
			}
			if !vma.prot.contains(prot_flags) {
				return -i32::from(Errno::Inval);
			}
			*key
		};

		// The extension must not run into the next VMA.
		if let Some((&next_start, _)) = guard.range((Bound::Excluded(key), Bound::Unbounded)).next()
			&& new_end > next_start
		{
			return -i32::from(Errno::Nomem);
		}

		guard.get_mut(&key).unwrap().end = new_end;

		return 0;
	}

	-i32::from(Errno::Inval)
}

// FIXME(ring0): "user-mode" only for now, see `sys_mmap`.
#[cfg(all(test, target_os = "none", feature = "user-mode"))]
mod tests {
	use alloc::collections::BTreeMap;
	use alloc::sync::Arc;
	use core::ptr;

	use hermit_sync::{RwSpinLock, without_interrupts};

	use super::*;

	const RW: VirtualMemoryAreaProt =
		VirtualMemoryAreaProt::READ.union(VirtualMemoryAreaProt::WRITE);

	/// Start of a code VMA below the heap, like the one of a loaded application.
	const CODE_START: VirtAddr = VirtAddr::new(0x0100_0000_0000);

	fn vma(start: VirtAddr, size: u64, mem_type: MemoryType) -> VirtualMemoryArea {
		VirtualMemoryArea::new(start, start + size, RW, mem_type)
	}

	/// Runs `f` with exactly `vmas` as the VMAs of the current task and removes them afterwards.
	fn with_vmas(
		vmas: &[VirtualMemoryArea],
		f: impl FnOnce(&Arc<RwSpinLock<BTreeMap<VirtAddr, VirtualMemoryArea>>>),
	) {
		let current_vmas =
			without_interrupts(|| core_scheduler().get_current_task().borrow().vmas.clone());
		assert!(
			current_vmas.read().is_empty(),
			"the test task already has VMAs"
		);

		for vma in vmas {
			current_vmas.write().insert(vma.start, *vma);
		}
		f(&current_vmas);
		current_vmas.write().clear();
	}

	#[test_case]
	fn mmap_creates_the_heap_at_heap_start() {
		with_vmas(&[vma(CODE_START, 0x1000, MemoryType::CODE)], |vmas| {
			let mut addr = ptr::null_mut();

			assert_eq!(sys_mmap(0x1000, RW, &mut addr), 0);
			assert_eq!(addr, HEAP_START_ADDR.as_mut_ptr());
			assert_eq!(
				vmas.read()[&HEAP_START_ADDR].end,
				HEAP_START_ADDR + 0x1000u64
			);
		});
	}

	#[test_case]
	fn mmap_extends_the_vma_ending_at_the_given_address() {
		with_vmas(&[vma(HEAP_START_ADDR, 0x1000, MemoryType::HEAP)], |vmas| {
			let mut addr = (HEAP_START_ADDR + 0x1000u64).as_mut_ptr();

			assert_eq!(sys_mmap(0x1000, RW, &mut addr), 0);
			assert_eq!(
				vmas.read()[&HEAP_START_ADDR].end,
				HEAP_START_ADDR + 0x2000u64
			);
		});
	}

	#[test_case]
	fn mmap_rejects_an_address_that_is_not_the_end_of_a_vma() {
		with_vmas(&[vma(HEAP_START_ADDR, 0x2000, MemoryType::HEAP)], |_| {
			let mut addr = (HEAP_START_ADDR + 0x1000u64).as_mut_ptr();

			assert_eq!(sys_mmap(0x1000, RW, &mut addr), -i32::from(Errno::Inval));
		});
	}

	#[test_case]
	fn mmap_rejects_growing_into_the_next_vma() {
		let next_start = HEAP_START_ADDR + 0x2000u64;
		with_vmas(
			&[
				vma(HEAP_START_ADDR, 0x1000, MemoryType::HEAP),
				vma(next_start, 0x1000, MemoryType::STACK),
			],
			|_| {
				let mut addr = (HEAP_START_ADDR + 0x1000u64).as_mut_ptr();

				assert_eq!(sys_mmap(0x2000, RW, &mut addr), -i32::from(Errno::Nomem));
			},
		);
	}
}
