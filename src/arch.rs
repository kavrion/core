//! Architecture abstraction.
//!
//! v1 targets x86_64. ARM64 is planned; code outside `arch/` must not assume
//! x86-specific details.

pub mod x86_64;

/// Initialize the current architecture.
///
/// On x86_64 this installs the GDT, TSS and IDT. Kept as the original entry
/// point for the boot sequence.
pub fn early_init() {
    x86_64::early_init();
}

/// Initialize the current architecture.
pub fn init() {
    x86_64::init();
}

/// Entry layout types re-exported for ABI policy adapters.
pub use x86_64::syscall::{RegisterSlot, SyscallEntryLayout};

/// Initialize the neutral `syscall` entry with its `iretq` return path.
///
/// Prepares the per-CPU GS area and kernel stack, then programs `EFER.SCE`,
/// `STAR`, `LSTAR`, `FMASK` (from the active [`SyscallEntryLayout`]),
/// `GS_BASE` and `KERNEL_GS_BASE` on bare metal. Must run after the GDT and
/// TSS are installed.
pub fn init_syscall() {
    x86_64::syscall::init();
}

/// Install the software syscall entry layout before user tasks run.
pub fn set_syscall_entry_layout(layout: SyscallEntryLayout) {
    x86_64::syscall::set_entry_layout(layout);
}

/// Active syscall entry layout.
pub fn syscall_entry_layout() -> SyscallEntryLayout {
    x86_64::syscall::entry_layout()
}

/// Register the handler used by the native syscall entry.
pub fn set_syscall_handler(handler: x86_64::syscall::SyscallHandler) {
    x86_64::syscall::set_handler(handler);
}

/// Register the personality hook used by the `int 0x80` bridge.
pub fn set_int80_hook(hook: x86_64::syscall::Int80Hook) {
    x86_64::syscall::set_int80_hook(hook);
}

/// Clear the personality hook used by the `int 0x80` bridge.
pub fn clear_int80_hook() {
    x86_64::syscall::clear_int80_hook();
}

/// Register the hook invoked after the native syscall handler and before
/// `iretq`.
///
/// The hook may return a different [`x86_64::syscall::SyscallFrame`] to switch
/// tasks; the assembly entry loads that frame before restoring registers. The
/// scheduling policy itself lives in `kernel`.
pub fn set_syscall_exit_hook(hook: x86_64::syscall::SyscallExitHook) {
    x86_64::syscall::set_exit_hook(hook);
}

/// Register the hook invoked for a timer IRQ that interrupted user mode.
///
/// The hook may return a different [`x86_64::exceptions::InterruptFrame`] to
/// switch tasks; the kernel registers `process::on_timer` for ring-3 frames.
pub fn set_timer_hook(hook: TimerHook) {
    x86_64::timer::set_timer_hook(hook);
}

/// Top of the static kernel stack used by the native syscall entry.
pub fn syscall_stack_top() -> u64 {
    x86_64::syscall::stack_top()
}

/// Set the kernel stack top loaded from `GS:8` on the next syscall.
///
/// Single-CPU: call only when no syscall is in flight on this CPU.
pub fn set_kernel_stack(top: u64) {
    x86_64::syscall::set_kernel_stack(top);
}

/// Enable maskable interrupts on the current CPU.
pub fn enable_interrupts() {
    x86_64::enable_interrupts();
}

/// Disable maskable interrupts and return the previous state.
pub fn disable_interrupts() -> crate::irq::InterruptState {
    x86_64::disable_interrupts()
}

/// Initialize the LAPIC timer from the ACPI MADT base address.
///
/// Also calibrates the free-running TSC against PIT channel 2 while interrupts
/// are masked; calibration failure is non-fatal and leaves the nominal tick
/// fallback active.
pub fn init_timer(local_apic_base: u32) -> Result<(), x86_64::timer::TimerError> {
    x86_64::timer::init(local_apic_base)
}

/// Wait for `count` timer ticks with interrupts enabled.
pub fn wait_ticks(count: u64) {
    x86_64::timer::wait_ticks(count)
}

/// Calibrate the monotonic TSC clock if it is not calibrated yet.
pub fn init_clock() -> Result<u64, x86_64::clock::ClockError> {
    x86_64::clock::init()
}

/// Monotonic time since clock initialization at boot as a
/// [`Duration`](crate::time::Duration).
///
/// Uses the calibrated TSC when available and falls back to the nominal LAPIC
/// tick rate otherwise. Readable with interrupts masked (`IF=0`).
pub fn monotonic_duration() -> crate::time::Duration {
    x86_64::timer::monotonic_duration()
}

/// Monotonic nanoseconds since clock initialization at boot, readable with
/// interrupts masked (`IF=0`).
pub fn monotonic_nanos() -> u64 {
    x86_64::timer::monotonic_nanos()
}

/// Neutral task frame used by process scheduling and ABI policy adapters.
pub type TaskFrame = x86_64::exceptions::InterruptFrame;

/// Start of the low user virtual window for the active architecture.
pub const USER_BASE: u64 = x86_64::syscall::USER_BASE;
/// End of the low user virtual window for the active architecture.
pub const USER_LIMIT: u64 = x86_64::syscall::USER_LIMIT;
/// User code selector value for the active architecture.
pub const USER_CODE_SELECTOR: u64 = x86_64::gdt::USER_CODE_SELECTOR as u64;
/// User data selector value for the active architecture.
pub const USER_DATA_SELECTOR: u64 = x86_64::gdt::USER_DATA_SELECTOR as u64;
/// Kernel code selector value for the active architecture.
pub const KERNEL_CODE_SELECTOR: u64 = x86_64::gdt::KERNEL_CODE_SELECTOR as u64;
/// Kernel data selector value for the active architecture.
pub const KERNEL_DATA_SELECTOR: u64 = x86_64::gdt::KERNEL_DATA_SELECTOR as u64;
/// Start of the kernel half of the address space.
pub const KERNEL_BASE: u64 = x86_64::KERNEL_BASE;
/// Timer interrupt vector.
pub const TIMER_VECTOR: u8 = x86_64::timer::TIMER_VECTOR;
/// Page-fault exception vector.
pub const PAGE_FAULT_VECTOR: u64 = x86_64::exceptions::PAGE_FAULT_VECTOR;
/// Size of the static kernel syscall stack.
pub const SYSCALL_STACK_SIZE: usize = x86_64::syscall::SYSCALL_STACK_SIZE;
/// Number of bootstrap child stacks in the core pool.
pub const CHILD_STACK_COUNT: usize = x86_64::syscall::CHILD_STACK_COUNT;
/// Size of each bootstrap child stack.
pub const CHILD_STACK_SIZE: usize = x86_64::syscall::CHILD_STACK_SIZE;

/// Signature of the timer hook invoked on a ring-3 tick.
pub type TimerHook = x86_64::timer::TimerHook;
/// Signature of the ring-3 page-fault hook.
pub type PageFaultHook = x86_64::exceptions::PageFaultHook;
/// Signature of the ring-3 non-page-fault exception hook.
pub type UserExceptionHook = x86_64::exceptions::UserExceptionHook;

/// Frame of the syscall currently being dispatched, if any.
pub fn current_frame() -> Option<*mut TaskFrame> {
    x86_64::syscall::current_frame()
}

/// Read a saved frame through a raw pointer.
pub fn read_frame(frame: *mut TaskFrame) -> Option<TaskFrame> {
    x86_64::syscall::read_frame(frame)
}

/// Read the saved code selector of a frame through a raw pointer.
pub fn read_frame_cs(frame: *mut TaskFrame) -> Option<u64> {
    x86_64::syscall::read_frame_cs(frame)
}

/// Write a saved frame through a raw pointer.
pub fn write_frame(frame: *mut TaskFrame, value: &TaskFrame) -> bool {
    x86_64::syscall::write_frame(frame, value)
}

/// Reset a frame for a fresh user execution image.
pub fn reset_frame_for_exec(frame: *mut TaskFrame, entry: u64, stack_top: u64) -> bool {
    x86_64::syscall::reset_frame_for_exec(frame, entry, stack_top)
}

/// Store a signed syscall result in a frame.
pub fn set_frame_result(frame: *mut TaskFrame, result: i64) {
    x86_64::syscall::set_frame_result(frame, result)
}

/// Program the TSS privilege stack top used by interrupt entries.
pub fn set_kernel_rsp0(top: u64) {
    x86_64::tss::set_rsp0(top);
}

/// Install the ring-3 page-fault hook.
pub fn set_page_fault_hook(hook: PageFaultHook) {
    x86_64::exceptions::set_page_fault_hook(hook);
}

/// Install the ring-3 non-page-fault exception hook.
pub fn set_user_exception_hook(hook: UserExceptionHook) {
    x86_64::exceptions::set_user_exception_hook(hook);
}

/// Monotonic timer ticks since timer initialization.
pub fn ticks() -> u64 {
    x86_64::timer::ticks()
}

/// Flush cached translations for `[start, end)` on the local CPU.
pub fn flush_local_tlb_range(start: u64, end: u64) {
    x86_64::ipi::flush_local_range(start, end);
}
