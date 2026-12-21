pub mod kernel;
pub mod mm;
#[cfg(target_os = "none")]
pub mod start;

#[cfg(feature = "user-mode")]
use x86_64::registers::segmentation::SegmentSelector;

use crate::arch::mm::paging::ExceptionStackFrame;

// TODO Consider swapping GS register even when using ring-0 apps only (instead of relying on the convention to never touch the GS register)
/// Swap the GS register if the user-space is interrupted.
#[cfg(feature = "user-mode")]
#[inline(always)]
pub(crate) fn swapgs(stack_frame: &ExceptionStackFrame) {
	use core::arch::asm;
	if stack_frame.code_segment != SegmentSelector(8) {
		unsafe {
			asm!("swapgs", options(nomem, nostack, preserves_flags));
		}
	}
}

#[cfg(not(feature = "user-mode"))]
#[inline(always)]
pub(crate) fn swapgs(_stack_frame: &ExceptionStackFrame) {}
