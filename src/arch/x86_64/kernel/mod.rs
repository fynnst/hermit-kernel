#[cfg(feature = "user-mode")]
use core::arch::asm;
use core::ptr;
#[cfg(feature = "loadable-applications")]
use core::slice;
use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

#[cfg(any(feature = "loadable-applications", feature = "fork"))]
use memory_addresses::PhysAddr;
#[cfg(feature = "loadable-applications")]
use memory_addresses::VirtAddr;
#[cfg(target_os = "none")]
use x86_64::registers::control::{Cr0, Cr4};

pub(crate) use self::apic::{set_oneshot_timer, wakeup_core};
// FIXME(ring0)
#[cfg(all(feature = "user-mode", feature = "fork"))]
pub use self::switch::prepare_fork_child_stack;
use crate::arch::x86_64::kernel::core_local::*;
#[cfg(any(target_os = "none", feature = "uhyve"))]
use crate::env;
#[cfg(feature = "uhyve")]
use crate::env::UhyveStartInfo;
#[cfg(feature = "fork")]
use crate::mm::frame_ref_inc_all;

pub mod apic;
#[cfg(all(target_arch = "x86_64", feature = "bga"))]
pub mod bga;
pub mod core_local;
pub mod gdt;
pub mod interrupts;
#[cfg(feature = "kernel-stack")]
pub mod kernel_stack;
#[cfg(all(not(feature = "pci"), feature = "virtio"))]
pub mod mmio;
#[cfg(feature = "pc-keyboard")]
pub mod pc_keyboard;
#[cfg(feature = "pci")]
pub mod pci;
pub mod pic;
pub mod pit;
pub mod processor;
pub mod scheduler;
pub mod serial;
pub mod switch;
#[cfg(feature = "user-mode")]
mod syscall;
pub(crate) mod systemtime;
#[cfg(feature = "vga")]
pub mod vga;

#[cfg(feature = "smp")]
pub fn get_possible_cpus() -> u32 {
	#[cfg(feature = "uhyve")]
	if let Some(num_cpus) = env::start_info().uhyve_num_cpus() {
		return num_cpus.get().try_into().unwrap();
	}

	apic::local_apic_id_count()
}

#[cfg(feature = "smp")]
pub fn get_processor_count() -> u32 {
	CPU_ONLINE.load(Ordering::Acquire)
}

#[cfg(not(feature = "smp"))]
pub fn get_processor_count() -> u32 {
	1
}

/// Real Boot Processor initialization as soon as we have put the first Welcome message on the screen.
#[cfg(target_os = "none")]
pub fn boot_processor_init() {
	processor::detect_features();
	processor::configure();

	#[cfg(feature = "vga")]
	vga::init();

	crate::mm::init();
	crate::mm::print_information();
	CoreLocal::get().add_irq_counter();
	env::init();
	gdt::add_current_core();
	interrupts::load_idt();
	pic::init();

	processor::detect_frequency();
	crate::logging::KERNEL_LOGGER.set_time(true);
	processor::print_information();
	debug!("Cr0 = {:?}", Cr0::read());
	debug!("Cr4 = {:?}", Cr4::read());
	interrupts::install();
	systemtime::init();

	#[cfg(feature = "acpi")]
	crate::acpi::init();

	#[cfg(feature = "pci")]
	pci::init();

	apic::init();
	scheduler::install_timer_handler();
	finish_processor_init();
}

/// Application Processor initialization
#[cfg(all(target_os = "none", feature = "smp"))]
pub fn application_processor_init() {
	CoreLocal::install();
	processor::configure();
	gdt::add_current_core();
	interrupts::load_idt();
	if processor::supports_x2apic() {
		apic::init_x2apic();
	}
	apic::init_local_apic();
	debug!("Cr0 = {:?}", Cr0::read());
	debug!("Cr4 = {:?}", Cr4::read());
	finish_processor_init();
}

fn finish_processor_init() {
	#[cfg(feature = "uhyve")]
	if env::start_info().is_uhyve() {
		// uhyve does not use apic::detect_from_acpi and therefore does not know the number of processors and
		// their APIC IDs in advance.
		// Therefore, we have to add each booted processor into the CPU_LOCAL_APIC_IDS vector ourselves.
		// Fortunately, the Local APIC IDs of uhyve are sequential and therefore match the Core IDs.
		apic::add_local_apic_id(core_id() as u8);

		// uhyve also boots each processor into _start itself and does not use apic::boot_application_processors.
		// Therefore, the current processor already needs to prepare the processor variables for a possible next processor.
		#[cfg(feature = "smp")]
		apic::init_next_processor_variables();
	}
}

pub fn boot_next_processor() {
	// This triggers apic::boot_application_processors (bare-metal/QEMU) or uhyve
	// to initialize the next processor.
	let cpu_online = CPU_ONLINE.fetch_add(1, Ordering::Release);

	#[cfg(feature = "uhyve")]
	if env::start_info().is_uhyve() {
		return;
	}

	if cpu_online == 0 {
		#[cfg(all(target_os = "none", feature = "smp"))]
		apic::boot_application_processors();
	}

	if !cfg!(feature = "smp") {
		apic::print_information();
	}
}

pub fn print_statistics() {
	interrupts::print_statistics();
}

/// `CPU_ONLINE` is the count of CPUs that finished initialization.
///
/// It also synchronizes initialization of CPU cores.
pub static CPU_ONLINE: AtomicU32 = AtomicU32::new(0);

pub static CURRENT_STACK_ADDRESS: AtomicPtr<u8> = AtomicPtr::new(ptr::null_mut());

#[cfg(feature = "loadable-applications")]
pub(crate) const USER_START: VirtAddr = VirtAddr::new(0x0100_0000_0000);
#[cfg(feature = "loadable-applications")]
// FIXME Eliminate dead code by introducing custom ring-0 program loader
#[cfg_attr(not(feature = "user-mode"), expect(dead_code))]
const USER_STACK: VirtAddr = VirtAddr::new(0x0180_0000_0000 - USER_STACK_SIZE as u64);
#[cfg(feature = "loadable-applications")]
// FIXME Eliminate dead code by introducing custom ring-0 program loader
#[cfg_attr(not(feature = "user-mode"), expect(dead_code))]
const USER_STACK_SIZE: usize = 0x8000;

#[allow(clippy::result_unit_err)]
#[cfg(feature = "loadable-applications")]
pub fn load_application<F>(code_size: u64, tls_size: u64, func: F) -> Result<(), ()>
where
	F: FnOnce(
		&'static mut [u8],
		Option<&'static mut [u8]>,
	) -> Result<Option<alloc::vec::Vec<u8>>, ()>,
{
	use alloc::sync::Arc;

	use ahash::RandomState;
	use align_address::Align;
	use free_list::PageLayout;
	use hashbrown::HashMap;
	use hermit_sync::RwSpinLock;
	use x86_64::structures::paging::{PageSize, Size4KiB as BasePageSize};

	use crate::arch::mm::paging::{self, PageTableEntryFlags, PageTableEntryFlagsExt};
	use crate::fd::{Fd, RawFd, stdio};
	use crate::mm::vma::*;
	use crate::mm::{FrameAlloc, PageRangeAllocator};

	// Each process has its own object map.
	let mut object_map = HashMap::<RawFd, Arc<async_lock::RwLock<Fd>>, RandomState>::with_hasher(
		RandomState::with_seeds(0, 0, 0, 0),
	);
	stdio::setup(&mut object_map);
	core_scheduler().set_current_task_object_map(Arc::new(RwSpinLock::new(object_map)));

	let code_size = (code_size as usize).align_up(BasePageSize::SIZE as usize);
	let layout = PageLayout::from_size_align(code_size, BasePageSize::SIZE as usize).unwrap();
	// Allocate zeroed to avoid exposing old data from a previous process
	let frame_range = FrameAlloc::allocate_zeroed(layout).unwrap();
	let physaddr = PhysAddr::from(frame_range.start());
	#[cfg(feature = "fork")]
	frame_ref_inc_all(physaddr, code_size);

	let mut flags = PageTableEntryFlags::normal();
	#[cfg(feature = "user-mode")]
	flags.user();
	flags.set_execute(true);
	paging::map::<BasePageSize>(
		USER_START,
		physaddr,
		code_size / BasePageSize::SIZE as usize,
		flags,
	);
	// vma.rs uses `x86_64::VirtAddr`.
	{
		let start: x86_64::VirtAddr = USER_START.into();
		let end: x86_64::VirtAddr = (USER_START + code_size).align_up(BasePageSize::SIZE).into();
		core_scheduler()
			.get_current_task()
			.borrow_mut()
			.vmas
			.write()
			.insert(
				start,
				VirtualMemoryArea::new(
					start,
					end,
					VirtualMemoryAreaProt::READ
						| VirtualMemoryAreaProt::WRITE
						| VirtualMemoryAreaProt::EXECUTE,
					MemoryType::CODE,
				),
			);
	}

	let loader_start_ptr = ptr::with_exposed_provenance_mut(USER_START.as_usize());
	let code_slice = unsafe { slice::from_raw_parts_mut(loader_start_ptr, code_size) };

	if tls_size > 0 {
		// To access TLS blocks on x86-64, TLS offsets are *subtracted* from the thread register value.
		// So the thread pointer needs to be `block_ptr + tls_offset`.
		// GNU style TLS requires `fs:0` to represent the same address as the thread pointer.
		// Since the thread pointer points to the end of the TLS blocks, we need to store it there.
		let tcb_size = size_of::<*mut ()>();
		let tls_offset = tls_size as usize;

		let tls_memsz = (tls_offset + tcb_size).align_up(BasePageSize::SIZE as usize);
		let layout = PageLayout::from_size(tls_memsz).unwrap();
		let frame_range = FrameAlloc::allocate(layout).unwrap();
		let physaddr = PhysAddr::from(frame_range.start());
		#[cfg(feature = "fork")]
		frame_ref_inc_all(physaddr, tls_memsz);

		#[cfg_attr(not(feature = "user-mode"), expect(unused_mut))]
		let mut flags = PageTableEntryFlags::normal();
		#[cfg(feature = "user-mode")]
		flags.user();
		let tls_virt =
			VirtAddr::from(USER_START.as_usize() + code_size + BasePageSize::SIZE as usize);
		paging::map::<BasePageSize>(
			tls_virt,
			physaddr,
			tls_memsz / BasePageSize::SIZE as usize,
			flags,
		);

		{
			let start: x86_64::VirtAddr = tls_virt.into();
			let end: x86_64::VirtAddr = (tls_virt + tls_memsz).align_up(BasePageSize::SIZE).into();
			core_scheduler()
				.get_current_task()
				.borrow_mut()
				.vmas
				.write()
				.insert(
					start,
					VirtualMemoryArea::new(
						start,
						end,
						VirtualMemoryAreaProt::READ | VirtualMemoryAreaProt::WRITE,
						MemoryType::TLS,
					),
				);
		}

		let block =
			unsafe { slice::from_raw_parts_mut(tls_virt.as_mut_ptr(), tls_offset + tcb_size) };
		for elem in block.iter_mut() {
			*elem = 0;
		}

		// thread_ptr = block_ptr + tls_offset
		let thread_ptr = block[tls_offset..].as_mut_ptr().cast::<()>();
		unsafe {
			thread_ptr.cast::<*mut ()>().write(thread_ptr);
		}
		processor::writefs(thread_ptr.expose_provenance());

		#[cfg_attr(not(feature = "user-mode"), expect(unused_variables))]
		let tls_init = func(code_slice, Some(block))?;

		// FIXME(ring0): Gated on "user-mode" because only the ring-3 thread path uses the
		// TLS template. Lower to "loadable-applications" once threads can be spawned in ring 0.
		#[cfg(feature = "user-mode")]
		if let Some(init) = tls_init {
			let template = Arc::new(crate::scheduler::task::TlsTemplate {
				size: tls_offset,
				init,
			});
			core_scheduler().set_current_task_tls_template(template);
		}

		Ok(())
	} else {
		func(code_slice, None)?;
		Ok(())
	}
}

#[cfg(feature = "user-mode")]
pub unsafe fn jump_to_user_land(
	entry_point: usize,
	args: alloc::vec::Vec<alloc::ffi::CString>,
	envs: alloc::vec::Vec<alloc::ffi::CString>,
) -> ! {
	use align_address::Align;
	use free_list::PageLayout;
	use x86_64::structures::paging::{
		PageSize, PageTableFlags as PageTableEntryFlags, Size4KiB as BasePageSize,
	};

	use crate::arch::kernel::scheduler::TaskStacks;
	use crate::arch::mm::paging;
	use crate::arch::x86_64::mm::paging::PageTableEntryFlagsExt;
	use crate::mm::FrameAlloc;
	use crate::mm::vma::*;

	debug!("Create new file descriptor table");
	core_scheduler().recreate_objmap().unwrap();

	// Using | instead of + to support both absolute and relative addresses.
	// Silently relies on the USER_START to be aligned to a power of two and being larger than the
	// entry_point address.
	let entry_point: usize = USER_START.as_usize() | entry_point;
	let stack_pointer: usize = USER_STACK.as_usize() + USER_STACK_SIZE - 8;

	let layout = PageLayout::from_size(USER_STACK_SIZE).unwrap();
	// Allocate zeroed to avoid exposing old data from a previous process
	let frame_range = FrameAlloc::allocate_zeroed(layout).unwrap();
	let phys_addr = PhysAddr::from(frame_range.start());
	let mut flags = PageTableEntryFlags::normal();
	flags.user();
	paging::map::<BasePageSize>(
		USER_STACK,
		phys_addr,
		USER_STACK_SIZE / BasePageSize::SIZE as usize,
		flags,
	);
	{
		let start: x86_64::VirtAddr = USER_STACK.into();
		let end: x86_64::VirtAddr = (USER_STACK + USER_STACK_SIZE).into();
		core_scheduler()
			.get_current_task()
			.borrow_mut()
			.vmas
			.write()
			.insert(
				start,
				VirtualMemoryArea::new(
					start,
					end,
					VirtualMemoryAreaProt::READ | VirtualMemoryAreaProt::WRITE,
					MemoryType::STACK,
				),
			);
	}
	#[cfg(feature = "fork")]
	frame_ref_inc_all(phys_addr, USER_STACK_SIZE);

	// argv and envp are null-terminated pointer arrays on the user stack.
	let ptr_count = args.len() + 1 + envs.len() + 1;
	let stack_pointer = stack_pointer - 128 /* red zone */ - ptr_count * size_of::<*mut u8>();
	let stack_ptr = ptr::with_exposed_provenance_mut::<*mut u8>(stack_pointer);
	let arrays = unsafe { slice::from_raw_parts_mut(stack_ptr, ptr_count) };
	let (argv, envp) = arrays.split_at_mut(args.len() + 1);
	let len = args
		.iter()
		.chain(envs.iter())
		.fold(0, |acc, x| acc + x.as_bytes_with_nul().len());
	// align stack pointer to fulfill the requirements of the x86_64 ABI
	let stack_pointer = (stack_pointer - len).align_down(16) - size_of::<usize>();

	let mut pos: usize = 0;
	for (dst, s) in argv
		.iter_mut()
		.zip(args.iter())
		.chain(envp.iter_mut().zip(envs.iter()))
	{
		let bytes = s.as_bytes_with_nul();
		*dst = ptr::with_exposed_provenance_mut::<u8>(stack_pointer + pos);
		pos += bytes.len();

		unsafe {
			dst.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
		}
	}
	argv[args.len()] = ptr::null_mut();
	envp[envs.len()] = ptr::null_mut();

	let argc = args.len();
	drop(args);
	drop(envs);

	debug!("Jump to user space at 0x{entry_point:x}, stack pointer 0x{stack_pointer:x}");

	unsafe {
		asm!(
			// No interrupt may arrive between swapgs and iretq: it would come from CS = 0x08,
			// so its handler would not swap back and would use the user GS as kernel GS.
			// iretq re-enables interrupts through the pushed RFLAGS (IF = 1).
			"cli",
			"and rsp, {0}",
			"swapgs",
			"push {1}",
			"push {2}",
			"push {3}",
			"push {4}",
			"push {5}",
			// Clear the registers so that state cannot leak.
			// rdi, rsi, and rdx carry argc, argv, and envp.
			"xor rax, rax", "xor rbx, rbx", "xor rcx, rcx", "xor rbp, rbp",
			"xor r8, r8", "xor r9, r9", "xor r10, r10",
			"xor r11, r11", "xor r12, r12", "xor r13, r13",
			"xor r14, r14", "xor r15, r15",
			"iretq",
			const u64::MAX - (TaskStacks::MARKER_SIZE as u64 - 1),
			const 0x23usize,
			in(reg) stack_pointer,
			const 0x1202u64,
			const 0x2busize,
			in(reg) entry_point,
			in("rdi") argc,
			in("rsi") argv.as_ptr(),
			in("rdx") envp.as_ptr(),
			options(noreturn)
		)
	}
}
