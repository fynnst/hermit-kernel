use core::arch::naked_asm;

use x86_64::registers::control::Cr0Flags;

use crate::arch::kernel::gdt::set_current_kernel_stack;

#[cfg(not(feature = "user-mode"))]
macro_rules! push_gs {
	() => {
		r#"
		"#
	};
}

#[cfg(not(feature = "user-mode"))]
macro_rules! pop_gs {
	() => {
		r#"
		"#
	};
}

#[cfg(all(feature = "fsgsbase", feature = "user-mode"))]
macro_rules! push_gs {
	() => {
		// The user GS base is parked in KERNEL_GS_BASE while in the kernel, but rdgsbase reads the
		// active GS base (the core's CoreLocal). Swap temporarily to read the user's value.
		// Interrupts are disabled during a context switch, so nothing can observe the swapped GS.
		r#"
		swapgs
		rdgsbase rax
		swapgs
		push rax
		"#
	};
}

#[cfg(all(feature = "fsgsbase", feature = "user-mode"))]
macro_rules! pop_gs {
	() => {
		// See push_gs: write the user's value to KERNEL_GS_BASE, not to the active GS base.
		r#"
		pop rax
		swapgs
		wrgsbase rax
		swapgs
		"#
	};
}

#[cfg(all(not(feature = "fsgsbase"), feature = "user-mode"))]
macro_rules! push_gs {
	() => {
		r#"
		mov ecx, 0xc0000102 // IA32_KERNEL_GS_BASE: holds the user GS base while in the kernel
		rdmsr
		sub rsp, 8
		mov [rsp+4], edx
		mov [rsp], eax
		"#
	};
}

#[cfg(all(not(feature = "fsgsbase"), feature = "user-mode"))]
macro_rules! pop_gs {
	() => {
		r#"
		mov ecx, 0xc0000102 // IA32_KERNEL_GS_BASE: holds the user GS base while in the kernel
		mov edx, [rsp+4]
		mov eax, [rsp]
		add rsp, 8
		wrmsr
		"#
	};
}

#[cfg(feature = "fsgsbase")]
macro_rules! push_fs {
	() => {
		r#"
		rdfsbase rax
		push rax
		"#
	};
}

#[cfg(feature = "fsgsbase")]
macro_rules! pop_fs {
	() => {
		r#"
		pop rax
		wrfsbase rax
		"#
	};
}

#[cfg(not(feature = "fsgsbase"))]
macro_rules! push_fs {
	() => {
		r#"
		mov ecx, 0xc0000100 // FS.Base Model Specific Register
		rdmsr
		sub rsp, 8
		mov [rsp+4], edx
		mov [rsp], eax
		"#
	};
}

#[cfg(not(feature = "fsgsbase"))]
macro_rules! pop_fs {
	() => {
		r#"
		mov ecx, 0xc0000100 // FS.Base Model Specific Register
		mov edx, [rsp+4]
		mov eax, [rsp]
		add rsp, 8
		wrmsr
		"#
	};
}

macro_rules! save_context {
	() => {
		concat!(
			r#"
			pushfq
			push rax
			push rcx
			push rdx
			push rbx
			push rbp
			push rsi
			push rdi
			push r8
			push r9
			push r10
			push r11
			push r12
			push r13
			push r14
			push r15
			"#,
			push_fs!(),
			push_gs!()
		)
	};
}

macro_rules! restore_context {
	() => {
		concat!(
			restore_context_without_return!(),
			r#"
			ret
			"#
		)
	};
}

macro_rules! restore_context_without_return {
	() => {
		concat!(
			pop_gs!(),
			pop_fs!(),
			r#"
			pop r15
			pop r14
			pop r13
			pop r12
			pop r11
			pop r10
			pop r9
			pop r8
			pop rdi
			pop rsi
			pop rbp
			pop rbx
			pop rdx
			pop rcx
			pop rax
			popfq
			"#
		)
	};
}

#[unsafe(naked)]
pub(crate) unsafe extern "C" fn switch_to_task(_old_stack: *mut usize, _new_stack: usize) {
	// `old_stack` is in `rdi` register
	// `new_stack` is in `rsi` register

	naked_asm!(
		save_context!(),
		// Store the old `rsp` behind `old_stack`
		"mov [rdi], rsp",
		// Set `rsp` to `new_stack`
		"mov rsp, rsi",
		// Set task switched flag
		"mov rax, cr0",
		"or rax, {task_switched}",
		"mov cr0, rax",
		// Set stack pointer in TSS
		"call {set_current_kernel_stack}",
		restore_context!(),
		task_switched = const Cr0Flags::TASK_SWITCHED.bits(),
		set_current_kernel_stack = sym set_current_kernel_stack,
	);
}

/// Performs a context switch to an idle task or a task, which already is owner
/// of the FPU.
#[unsafe(naked)]
pub(crate) unsafe extern "C" fn switch_to_fpu_owner(_old_stack: *mut usize, _new_stack: usize) {
	// `old_stack` is in `rdi` register
	// `new_stack` is in `rsi` register

	naked_asm!(
		save_context!(),
		// Store the old `rsp` behind `old_stack`
		"mov [rdi], rsp",
		// Set `rsp` to `new_stack`
		"mov rsp, rsi",
		// Don't set task switched flag, as we switch to fpu owner.
		// Set stack pointer in TSS
		"call {set_current_kernel_stack}",
		restore_context!(),
		set_current_kernel_stack = sym set_current_kernel_stack,
	);
}
