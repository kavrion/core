//! System call entry: neutral `syscall` convention plus the generic `int 0x80`
//! bridge.
//!
//! The entry mechanism is architecture-owned, but the software convention for
//! passing the call number, arguments and result is a configurable
//! [`SyscallEntryLayout`]. The default layout is the neutral KNA-1 x86_64
//! convention documented on [`SyscallEntryLayout::NEUTRAL`]. An ABI personality
//! adapter may install a different layout (register selection and `FMASK`)
//! before user tasks run through [`set_entry_layout`]; a compatibility adapter
//! installs its own entry module layout rather than the core hard-coding that
//! convention.
//!
//! The entry builds the canonical [`InterruptFrame`] (22 words) and resumes
//! with `iretq`, exactly like [`super::exceptions::exception_dispatch`]. Using
//! one return path keeps the real `rcx`/`r11` registers of an interrupted task
//! instead of aliasing them with RIP/RFLAGS as `sysret` did, which is the
//! prerequisite for timer preemption.
//!
//! The `int 0x80` gate is a neutral bridge: when an ABI-personality hook is
//! registered through [`set_int80_hook`] it owns the frame; otherwise the
//! bridge writes the neutral [`KernelError::NotSupported`] status into the
//! configured result slot and never assumes a legacy register convention.

use core::cell::UnsafeCell;
use core::mem::size_of;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};

use super::exceptions::InterruptFrame;
use super::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::KernelError;
use crate::sync::{Once, SpinLock};

/// Start of the low user virtual window.
pub const USER_BASE: u64 = 0x0040_0000;
/// End of the low user virtual window (1 GiB).
///
/// Fixed-address `ET_EXEC` binaries such as GCC's `cc1` (~54 MiB) and their
/// `brk` need more than the original 4 MiB; the window uses the full first
/// PDPT slot (1 GiB) so `malloc`/`brk` of large compilers (rustc-LLVM, C++),
/// including high-`ET_DYN` mains that keep `brk = USER_BASE`, has headroom
/// without changing the page-table depth. The high region at
/// [`crate::user_space::USER_HIGH_BASE`] remains the primary address space
/// for PIE/anonymous mappings.
pub const USER_LIMIT: u64 = 0x4000_0000;

/// Size of the static kernel stack used by the native syscall entry.
pub const SYSCALL_STACK_SIZE: usize = 16 * 1024;

/// `STAR` value for this GDT.
///
/// Bits 47..32 hold the ring-0 code selector (`0x08`); bits 63..48 hold the
/// ring-0 data selector (`0x10`). The CPU uses the low half when `syscall`
/// enters the kernel. The high half (which `sysret` would use to derive user
/// selectors) is kept consistent but is no longer the return path.
pub const STAR_VALUE: u64 = (0x10 << 48) | (0x08 << 32);

/// Default neutral `FMASK`: clear TF, IF, DF, IOPL, NT, RF, AC and ID on entry.
///
/// The composition or an ABI policy may replace this value through the active
/// [`SyscallEntryLayout`]. The mask only clears defined control bits and leaves
/// arithmetic flags untouched.
pub const NEUTRAL_FMASK: u64 =
    (1 << 8) | (1 << 9) | (1 << 10) | (3 << 12) | (1 << 14) | (1 << 16) | (1 << 18) | (1 << 21);

/// Register slot inside an [`InterruptFrame`] used by a syscall convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterSlot {
    R15,
    R14,
    R13,
    R12,
    R11,
    R10,
    R9,
    R8,
    Rbp,
    Rdi,
    Rsi,
    Rdx,
    Rcx,
    Rbx,
    Rax,
}

impl RegisterSlot {
    /// Compact four-bit identity used by the lock-free layout snapshot.
    const fn encode(self) -> u32 {
        match self {
            Self::R15 => 0,
            Self::R14 => 1,
            Self::R13 => 2,
            Self::R12 => 3,
            Self::R11 => 4,
            Self::R10 => 5,
            Self::R9 => 6,
            Self::R8 => 7,
            Self::Rbp => 8,
            Self::Rdi => 9,
            Self::Rsi => 10,
            Self::Rdx => 11,
            Self::Rcx => 12,
            Self::Rbx => 13,
            Self::Rax => 14,
        }
    }

    /// Decode a four-bit identity; unknown bits fall back to `Rax`.
    const fn decode(bits: u32) -> Self {
        match bits {
            0 => Self::R15,
            1 => Self::R14,
            2 => Self::R13,
            3 => Self::R12,
            4 => Self::R11,
            5 => Self::R10,
            6 => Self::R9,
            7 => Self::R8,
            8 => Self::Rbp,
            9 => Self::Rdi,
            10 => Self::Rsi,
            11 => Self::Rdx,
            12 => Self::Rcx,
            13 => Self::Rbx,
            14 => Self::Rax,
            _ => Self::Rax,
        }
    }

    /// Read this register from `frame`.
    pub const fn read(self, frame: &InterruptFrame) -> u64 {
        match self {
            Self::R15 => frame.r15,
            Self::R14 => frame.r14,
            Self::R13 => frame.r13,
            Self::R12 => frame.r12,
            Self::R11 => frame.r11,
            Self::R10 => frame.r10,
            Self::R9 => frame.r9,
            Self::R8 => frame.r8,
            Self::Rbp => frame.rbp,
            Self::Rdi => frame.rdi,
            Self::Rsi => frame.rsi,
            Self::Rdx => frame.rdx,
            Self::Rcx => frame.rcx,
            Self::Rbx => frame.rbx,
            Self::Rax => frame.rax,
        }
    }

    /// Write `value` into this register of `frame`.
    pub fn write(self, frame: &mut InterruptFrame, value: u64) {
        match self {
            Self::R15 => frame.r15 = value,
            Self::R14 => frame.r14 = value,
            Self::R13 => frame.r13 = value,
            Self::R12 => frame.r12 = value,
            Self::R11 => frame.r11 = value,
            Self::R10 => frame.r10 = value,
            Self::R9 => frame.r9 = value,
            Self::R8 => frame.r8 = value,
            Self::Rbp => frame.rbp = value,
            Self::Rdi => frame.rdi = value,
            Self::Rsi => frame.rsi = value,
            Self::Rdx => frame.rdx = value,
            Self::Rcx => frame.rcx = value,
            Self::Rbx => frame.rbx = value,
            Self::Rax => frame.rax = value,
        }
    }
}

/// Software syscall entry layout: number/argument/result registers plus `FMASK`.
///
/// The hardware `syscall` instruction fixes only `rcx`/`r11`; the call number,
/// arguments and result slots are software policy. The core dispatcher reads
/// the active layout instead of assuming a particular ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyscallEntryLayout {
    /// Register holding the syscall number.
    pub number: RegisterSlot,
    /// Registers holding arguments 1..6 in order.
    pub args: [RegisterSlot; 6],
    /// Register receiving the signed result/status.
    pub result: RegisterSlot,
    /// `MSR_FMASK` value programmed for hardware entries.
    pub fmask: u64,
}

impl SyscallEntryLayout {
    /// Neutral KNA-1 x86_64 convention: `rax` number, `rdi`, `rsi`, `rdx`,
    /// `r10`, `r8`, `r9` arguments, `rax` result, [`NEUTRAL_FMASK`] mask.
    ///
    /// This layout is the core default and is not tied to any userspace ABI;
    /// personality adapters may install their own register selection and mask.
    pub const NEUTRAL: Self = Self {
        number: RegisterSlot::Rax,
        args: [
            RegisterSlot::Rdi,
            RegisterSlot::Rsi,
            RegisterSlot::Rdx,
            RegisterSlot::R10,
            RegisterSlot::R8,
            RegisterSlot::R9,
        ],
        result: RegisterSlot::Rax,
        fmask: NEUTRAL_FMASK,
    };

    /// Read the syscall number from `frame` using this layout.
    pub const fn number(&self, frame: &InterruptFrame) -> u64 {
        self.number.read(frame)
    }

    /// Read the six syscall arguments from `frame` using this layout.
    pub const fn args(&self, frame: &InterruptFrame) -> [u64; 6] {
        [
            self.args[0].read(frame),
            self.args[1].read(frame),
            self.args[2].read(frame),
            self.args[3].read(frame),
            self.args[4].read(frame),
            self.args[5].read(frame),
        ]
    }

    /// Write the signed result into the configured result register.
    pub fn write_result(&self, frame: &mut InterruptFrame, result: i64) {
        self.result.write(frame, result as u64);
    }

    /// Pack the number/result/argument register selection into one word.
    const fn pack_registers(&self) -> u32 {
        let mut packed = self.number.encode() | (self.result.encode() << 4);
        let mut index = 0usize;
        while index < self.args.len() {
            packed |= self.args[index].encode() << (8 + (index as u32) * 4);
            index += 1;
        }
        packed
    }
}

/// Decode `(number, args, result)` from a packed register layout.
const fn decode_register_layout(packed: u32) -> (RegisterSlot, [RegisterSlot; 6], RegisterSlot) {
    (
        RegisterSlot::decode(packed & 0xf),
        [
            RegisterSlot::decode((packed >> 8) & 0xf),
            RegisterSlot::decode((packed >> 12) & 0xf),
            RegisterSlot::decode((packed >> 16) & 0xf),
            RegisterSlot::decode((packed >> 20) & 0xf),
            RegisterSlot::decode((packed >> 24) & 0xf),
            RegisterSlot::decode((packed >> 28) & 0xf),
        ],
        decode_result_slot(packed),
    )
}

/// Decode the result register from a packed register layout.
const fn decode_result_slot(packed: u32) -> RegisterSlot {
    RegisterSlot::decode((packed >> 4) & 0xf)
}

/// Initial user `RFLAGS` for a program entered through `iretq`.
///
/// Bit 1 is reserved and must stay set; bit 9 (IF) enables interrupts.
const USER_RFLAGS_IF: u64 = 0x202;

/// Signature of the registered syscall handler.
pub type SyscallHandler = fn(u64, u64, u64, u64, u64, u64, u64) -> i64;

/// Signature of the hook invoked on the way out of the native syscall entry.
///
/// The hook receives the frame whose configured result register already holds
/// the handler result and returns the frame the assembly stub must resume
/// from. Returning a different frame lets the scheduler switch tasks before
/// `iretq`.
pub type SyscallExitHook = fn(*mut InterruptFrame) -> *mut InterruptFrame;

/// Signature of the ABI-personality hook invoked by the `int 0x80` bridge.
pub type Int80Hook = fn(&mut InterruptFrame);

/// Registered handler; zero means "none".
static HANDLER: AtomicUsize = AtomicUsize::new(0);

/// Packed register mapping of the active layout, neutral by default.
///
/// A single atomic keeps the syscall entry and `set_frame_result` fast paths
/// lock-free and tear-free. `fmask` is published together with the register
/// mapping through [`ENTRY_LAYOUT_SEQ`].
const NEUTRAL_PACKED_REGISTERS: u32 = SyscallEntryLayout::NEUTRAL.pack_registers();
static ENTRY_LAYOUT_REGS: AtomicU32 = AtomicU32::new(NEUTRAL_PACKED_REGISTERS);
/// `FMASK` paired with [`ENTRY_LAYOUT_REGS`]; neutral by default.
static ENTRY_LAYOUT_FMASK: AtomicU64 = AtomicU64::new(NEUTRAL_FMASK);
/// Sequence counter for coherent layout snapshots: odd while publishing.
static ENTRY_LAYOUT_SEQ: AtomicU64 = AtomicU64::new(0);
/// Serializes the rare [`set_entry_layout`] writers.
static ENTRY_LAYOUT_WRITER: SpinLock<()> = SpinLock::new(());

/// Registered exit hook; zero means identity.
static EXIT_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Registered `int 0x80` personality hook; zero means "none".
static INT80_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Frame currently inside the dispatcher; zero outside a syscall.
static CURRENT_FRAME: AtomicUsize = AtomicUsize::new(0);

/// Serializes Rust access to the mutable part of the GS area.
static STACK_LOCK: SpinLock<()> = SpinLock::new(());

/// Register the handler used by both the native entry and the `int 0x80`
/// bridge. Passing a function pointer replaces any previous handler.
pub fn set_handler(handler: SyscallHandler) {
    HANDLER.store(handler as usize, Ordering::Release);
}

/// Return a coherent snapshot of the active syscall entry layout.
///
/// Reads use the sequence-locked `(registers, fmask)` pair so a concurrent
/// layout update can never return a torn combination. The syscall hot path
/// does not call this function: it loads the packed register atomic directly.
pub fn entry_layout() -> SyscallEntryLayout {
    loop {
        let seq = ENTRY_LAYOUT_SEQ.load(Ordering::SeqCst);
        if !seq.is_multiple_of(2) {
            core::hint::spin_loop();
            continue;
        }
        let packed = ENTRY_LAYOUT_REGS.load(Ordering::SeqCst);
        let fmask = ENTRY_LAYOUT_FMASK.load(Ordering::SeqCst);
        fence(Ordering::Acquire);
        if ENTRY_LAYOUT_SEQ.load(Ordering::SeqCst) == seq {
            let (number, args, result) = decode_register_layout(packed);
            return SyscallEntryLayout {
                number,
                args,
                result,
                fmask,
            };
        }
    }
}

/// Install the software syscall entry layout used by subsequent entries.
///
/// The kernel composition calls this during boot before any user task runs
/// (native profile leaves [`SyscallEntryLayout::NEUTRAL`], the compatibility
/// adapter installs its own layout). When bare-metal syscall entry has already
/// been initialized, the new `FMASK` is programmed immediately; callers must
/// not change it while another CPU is inside a syscall.
pub fn set_entry_layout(layout: SyscallEntryLayout) {
    {
        let _guard = ENTRY_LAYOUT_WRITER.lock();
        let seq = ENTRY_LAYOUT_SEQ.load(Ordering::Relaxed);
        ENTRY_LAYOUT_SEQ.store(seq.wrapping_add(1), Ordering::SeqCst);
        ENTRY_LAYOUT_REGS.store(layout.pack_registers(), Ordering::SeqCst);
        ENTRY_LAYOUT_FMASK.store(layout.fmask, Ordering::SeqCst);
        ENTRY_LAYOUT_SEQ.store(seq.wrapping_add(2), Ordering::SeqCst);
    }
    #[cfg(all(target_arch = "x86_64", not(test)))]
    if INIT.is_completed() {
        // SAFETY: CPL0 context updating the architectural FMASK MSR for the
        // current CPU; callers change the layout during boot or with tasks
        // quiesced.
        unsafe {
            write_msr(MSR_FMASK, layout.fmask);
        }
    }
}

/// Register the hook invoked after the handler result is stored in `rax`.
///
/// Passing a function pointer replaces any previous hook. The default is the
/// identity: the native entry resumes from the frame it built.
pub fn set_exit_hook(hook: SyscallExitHook) {
    EXIT_HOOK.store(hook as usize, Ordering::Release);
}

/// Register the ABI-personality hook invoked by [`dispatch_int80`].
///
/// The hook receives the saved interrupt frame and may update it in place.
/// Passing a function pointer replaces any previous hook.
pub fn set_int80_hook(hook: Int80Hook) {
    INT80_HOOK.store(hook as usize, Ordering::Release);
}

/// Remove the `int 0x80` personality hook.
///
/// After clearing, [`dispatch_int80`] falls back to the neutral
/// [`KernelError::NotSupported`] status in the configured result slot.
pub fn clear_int80_hook() {
    INT80_HOOK.store(0, Ordering::Release);
}

/// Frame being dispatched, or `None` outside the native syscall entry.
///
/// The pointer is valid only while `current_frame()` returns `Some`; it is
/// cleared before the assembly stub resumes user mode.
pub fn current_frame() -> Option<*mut InterruptFrame> {
    let raw = CURRENT_FRAME.load(Ordering::Acquire);
    if raw == 0 {
        None
    } else {
        Some(raw as *mut InterruptFrame)
    }
}

/// Per-CPU area addressed through `GS` after the entry `swapgs`.
///
/// Offset 0 holds the user stack pointer saved on entry; offset 8 holds the
/// kernel stack top. The assembly stub reads and writes these fields directly.
#[repr(C)]
struct SyscallArea {
    user_rsp: UnsafeCell<u64>,
    kernel_rsp: u64,
}

#[repr(C, align(16))]
struct SyscallAreaStorage(UnsafeCell<SyscallArea>);

// SAFETY: the area has static lifetime. Rust only initializes it while `Once`
// excludes concurrent callers and never reads `user_rsp` outside host tests;
// the CPU assembly stub writes `user_rsp` and reads `kernel_rsp` during a
// syscall. No Rust reference to the area survives a syscall.
unsafe impl Sync for SyscallAreaStorage {}

static SYSCALL_AREA: SyscallAreaStorage = SyscallAreaStorage(UnsafeCell::new(SyscallArea {
    user_rsp: UnsafeCell::new(0),
    kernel_rsp: 0,
}));

#[repr(C, align(16))]
struct SyscallStack(UnsafeCell<[u8; SYSCALL_STACK_SIZE]>);

// SAFETY: the bytes are only used by the CPU as a stack. Rust never reads or
// writes them, so there is nothing to synchronize.
unsafe impl Sync for SyscallStack {}

static SYSCALL_STACK: SyscallStack = SyscallStack(UnsafeCell::new([0; SYSCALL_STACK_SIZE]));

/// Number of stacks in the static early child process pool.
///
/// The early layout assigns the static syscall stack to slot 0 (PID 1) and one
/// pool stack to each early child slot `1..=CHILD_STACK_COUNT`. The full
/// scheduler in `kernel` heap-allocates a private 128 KiB stack lazily for
/// every slot up to [`CHILD_STACK_PROCESS_LIMIT`]; this fixed pool stays small
/// as a fallback for the early entry instead of scaling the static BSS with
/// the process table. Callers must treat [`child_stack_top`] returning `None`
/// (index `>= CHILD_STACK_COUNT`) as a normal out-of-range condition.
pub const CHILD_STACK_COUNT: usize = 31;
/// Maximum number of process slots the scheduler supports, including PID 1.
///
/// Must stay in sync with `kernel::process::MAX_PROCESSES` (256 slots); the
/// assert in both crates enforces the match. Only `CHILD_STACK_COUNT` of the
/// child slots have a static early stack; the rest are heap-backed.
pub const CHILD_STACK_PROCESS_LIMIT: usize = 256;
/// Size of each child process kernel stack.
pub const CHILD_STACK_SIZE: usize = 16 * 1024;

const _: () = assert!(CHILD_STACK_PROCESS_LIMIT > CHILD_STACK_COUNT);
const _: () = assert!(CHILD_STACK_PROCESS_LIMIT >= 128);

#[repr(C, align(16))]
struct ChildStack(UnsafeCell<[u8; CHILD_STACK_SIZE]>);

// SAFETY: the bytes are only used by the CPU as a stack. Rust never reads or
// writes them, so there is nothing to synchronize; `UnsafeCell` keeps the pool
// in writable memory instead of read-only `.rodata`.
unsafe impl Sync for ChildStack {}

static CHILD_STACKS: [ChildStack; CHILD_STACK_COUNT] =
    [const { ChildStack(UnsafeCell::new([0; CHILD_STACK_SIZE])) }; CHILD_STACK_COUNT];

static INIT: Once = Once::new();

/// Top of the static kernel stack used by the native syscall entry.
pub fn stack_top() -> u64 {
    SYSCALL_STACK.0.get() as u64 + SYSCALL_STACK_SIZE as u64
}

/// Top of child process stack `index`, or `None` when out of range.
///
/// The returned address is 16-byte aligned and points one past a writable
/// stack of at least [`CHILD_STACK_SIZE`] bytes.
pub fn child_stack_top(index: usize) -> Option<u64> {
    CHILD_STACKS
        .get(index)
        .map(|stack| stack.0.get() as u64 + CHILD_STACK_SIZE as u64)
}

/// Set the kernel stack top loaded from `GS:8` on the next syscall.
///
/// Single-CPU only: the caller must ensure no syscall is in flight on this CPU.
/// Normally used during boot or from a context switch with interrupts disabled.
pub fn set_kernel_stack(top: u64) {
    let _guard = STACK_LOCK.lock();
    // SAFETY: the lock serializes Rust access, the area has static lifetime,
    // and the caller guarantees no syscall is using it concurrently.
    unsafe {
        let area = &mut *SYSCALL_AREA.0.get();
        area.kernel_rsp = top;
    }
}

/// Kernel stack top currently advertised through `GS:8`.
pub fn kernel_stack_top() -> u64 {
    let _guard = STACK_LOCK.lock();
    // SAFETY: the lock is held and the area has static lifetime.
    unsafe { (*SYSCALL_AREA.0.get()).kernel_rsp }
}

fn area_address() -> u64 {
    SYSCALL_AREA.0.get() as u64
}

/// Prepare the per-CPU GS area and the syscall stack, then program the MSRs on
/// bare metal: `EFER.SCE`, `STAR`, `LSTAR`, `FMASK`, `GS_BASE = 0` and
/// `KERNEL_GS_BASE = &area`.
///
/// Must run after the GDT and TSS are installed, because `STAR` names their
/// selectors. Safe to call more than once; only the first call has an effect.
pub fn init() {
    INIT.call_once(|| {
        {
            let _guard = STACK_LOCK.lock();
            // SAFETY: the lock serializes Rust access to the area, `Once`
            // guarantees this runs once, and the storage has static lifetime.
            unsafe {
                let area = &mut *SYSCALL_AREA.0.get();
                *area.user_rsp.get() = 0;
            }
        }
        set_kernel_stack(stack_top());
        #[cfg(all(target_arch = "x86_64", not(test)))]
        {
            let fmask = entry_layout().fmask;
            // SAFETY: bare-metal boot context after the GDT/TSS exist; the
            // area address is a valid static and the MSR writes are legal at
            // CPL0.
            unsafe {
                program_msrs(area_address(), fmask);
            }
        }
    });
}

/// Address of the native entry stub, or zero on host/test builds.
pub fn entry_address() -> u64 {
    #[cfg(all(target_arch = "x86_64", not(test)))]
    {
        // The symbol is defined by the `global_asm!` block below; the cast
        // only observes its address.
        x86_64_syscall_entry as *const () as usize as u64
    }
    #[cfg(not(all(target_arch = "x86_64", not(test))))]
    {
        0
    }
}

/// Deprecated name kept while the kernel migrates to [`InterruptFrame`].
///
/// The native `syscall` entry now builds the canonical 22-word interrupt frame,
/// so `rcx` and `r11` are real registers and RIP/RFLAGS live in their own
/// fields.
pub type SyscallFrame = InterruptFrame;

/// Call the registered handler, or `None` when there is none.
fn call_registered(number: u64, args: [u64; 6]) -> Option<i64> {
    let raw = HANDLER.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    // SAFETY: only `set_handler` writes this atomic and it always stores a
    // valid `SyscallHandler` converted from a function pointer. The acquire
    // load pairs with the release store, so the pointed-to code is visible.
    let handler: SyscallHandler = unsafe { core::mem::transmute(raw) };
    Some(handler(
        number, args[0], args[1], args[2], args[3], args[4], args[5],
    ))
}

/// Common Rust entry called by the assembly stub.
///
/// The frame is published through [`current_frame`] for the handler, the result
/// is stored in `rax`, the registered exit hook runs and `CURRENT_FRAME` is
/// cleared. The returned pointer is the frame the stub must resume from; a hook
/// may return a different frame whose context was copied onto this stack.
///
/// # Safety
/// `frame` must point to a valid [`InterruptFrame`] built by
/// `x86_64_syscall_entry` and must remain valid for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn x86_64_syscall_dispatch(
    frame: *mut InterruptFrame,
) -> *mut InterruptFrame {
    if frame.is_null() {
        halt();
    }
    CURRENT_FRAME.store(frame as usize, Ordering::Release);

    {
        // SAFETY: the caller is the assembly entry, which builds the frame on
        // the kernel stack and passes its address in RDI; the pointer stays
        // valid for the whole call and is not aliased.
        let current = unsafe { &mut *frame };
        let (number_slot, arg_slots, result_slot) =
            decode_register_layout(ENTRY_LAYOUT_REGS.load(Ordering::Acquire));
        let number = number_slot.read(current);
        let args = [
            arg_slots[0].read(current),
            arg_slots[1].read(current),
            arg_slots[2].read(current),
            arg_slots[3].read(current),
            arg_slots[4].read(current),
            arg_slots[5].read(current),
        ];
        let result = match call_registered(number, args) {
            Some(result) => result,
            None => KernelError::NotSupported.as_status(),
        };
        result_slot.write(current, result as u64);
    }

    let raw_hook = EXIT_HOOK.load(Ordering::Acquire);
    let next = if raw_hook == 0 {
        frame
    } else {
        // SAFETY: only `set_exit_hook` writes this atomic and it always stores
        // a valid `SyscallExitHook` converted from a function pointer. The
        // acquire load pairs with the release store.
        let hook: SyscallExitHook = unsafe { core::mem::transmute(raw_hook) };
        hook(frame)
    };

    CURRENT_FRAME.store(0, Ordering::Release);
    next
}

/// Store the syscall result in a frame returned by [`current_frame`] or a hook.
///
/// A null pointer is ignored. Otherwise the pointer must come from the syscall
/// entry and stay valid for the duration of the call.
///
/// The signature stays safe on purpose so `kernel` never needs `unsafe`; the
/// pointer contract is enforced by the entry and the other helpers here.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn set_frame_result(frame: *mut InterruptFrame, result: i64) {
    if frame.is_null() {
        return;
    }
    let result_slot = decode_result_slot(ENTRY_LAYOUT_REGS.load(Ordering::Acquire));
    // SAFETY: the caller passes a non-null frame produced by the syscall entry
    // or a hook; writing the configured result register does not move or alias
    // the frame.
    unsafe {
        result_slot.write(&mut *frame, result as u64);
    }
}

/// Size in bytes of [`InterruptFrame`] (22 words).
pub const fn frame_size() -> usize {
    size_of::<InterruptFrame>()
}

/// Read only the saved `cs` of a frame built by an interrupt or syscall entry.
///
/// Returns `None` for a null pointer. `cs` belongs to the part the CPU always
/// pushes, so this is valid even for a ring-0 frame whose trailing `rsp`/`ss`
/// slots do not exist; callers use it to decide whether the full 22-word frame
/// can be read safely.
///
/// The signature stays safe on purpose so `kernel` never needs `unsafe`; the
/// pointer contract is the same as [`read_frame`].
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn read_frame_cs(frame: *mut InterruptFrame) -> Option<u64> {
    if frame.is_null() {
        return None;
    }
    // SAFETY: every entry stub initializes RIP, CS and RFLAGS; CS sits before
    // the optional RSP/SS slots, so reading this one field is always valid.
    Some(unsafe { core::ptr::addr_of!((*frame).cs).read() })
}

/// Read the saved register frame behind `frame`.
///
/// Returns `None` for a null pointer. Otherwise `frame` must come from the
/// syscall entry or the exit hook, and the pointed task must still be saved.
/// The returned value is a plain copy, so later writes through the pointer do
/// not affect it.
///
/// The signature stays safe on purpose so `kernel` never needs `unsafe`; the
/// pointer contract is the same as [`set_frame_result`].
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn read_frame(frame: *mut InterruptFrame) -> Option<InterruptFrame> {
    if frame.is_null() {
        return None;
    }
    // SAFETY: the caller passes a non-null frame produced by the syscall entry
    // or the exit hook; it stays valid while the task is saved.
    // `InterruptFrame` is `Copy`, so reading through the pointer neither moves
    // nor aliases the stored value.
    Some(unsafe { core::ptr::read(frame) })
}

/// Overwrite the saved register frame behind `frame` with `value`.
///
/// Returns `false` for a null pointer, otherwise `true`. Same pointer contract
/// as [`read_frame`]; `value` is copied, so the caller keeps ownership.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn write_frame(frame: *mut InterruptFrame, value: &InterruptFrame) -> bool {
    if frame.is_null() {
        return false;
    }
    // SAFETY: the caller passes a non-null frame produced by the syscall entry
    // or the exit hook; it stays valid while the task is saved. Writing the
    // frame in place does not move or alias it, and `value` is a fully
    // initialized `InterruptFrame`.
    unsafe {
        core::ptr::write(frame, *value);
    }
    true
}

/// Reset a saved frame so `iretq` enters a new program image.
///
/// Clears every general-purpose register plus `vector`/`error_code`, then sets
/// `rip = entry`, `rsp = stack_top` (user RSP), `rflags = 0x202` (IF plus the
/// reserved bit), the user CS/SS selectors and `rax = 0`. This is the context
/// `execve` resumes from after replacing the user window; it is also the
/// initial frame of a fresh user task.
///
/// `frame` must be non-null, `entry` and `stack_top` must be non-zero, and
/// `stack_top` must be 16-byte aligned as required by the user ABI. Returns
/// `false` and leaves the frame untouched when a check fails.
///
/// The signature stays safe on purpose so `kernel` never needs `unsafe`; the
/// pointer contract is the same as [`set_frame_result`].
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn reset_frame_for_exec(frame: *mut InterruptFrame, entry: u64, stack_top: u64) -> bool {
    if frame.is_null() || entry == 0 || stack_top == 0 || !stack_top.is_multiple_of(16) {
        return false;
    }
    // SAFETY: `frame` is non-null and comes from the syscall entry or the exit
    // hook (caller contract); writing the whole frame does not move or alias
    // it.
    unsafe {
        *frame = InterruptFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rbp: 0,
            rdi: 0,
            rsi: 0,
            rdx: 0,
            rcx: 0,
            rbx: 0,
            rax: 0,
            vector: 0,
            error_code: 0,
            rip: entry,
            cs: USER_CODE_SELECTOR as u64,
            rflags: USER_RFLAGS_IF,
            rsp: stack_top,
            ss: USER_DATA_SELECTOR as u64,
        };
    }
    true
}

/// Neutral `int 0x80` bridge.
///
/// When an ABI-personality hook is registered through [`set_int80_hook`], it is
/// invoked with the frame and owns the result convention. Without a hook the
/// bridge is a neutral stub: it writes [`KernelError::NotSupported`] into the
/// configured result register and never interprets legacy register layouts in
/// the core.
pub fn dispatch_int80(frame: &mut InterruptFrame) {
    let raw_hook = INT80_HOOK.load(Ordering::Acquire);
    if raw_hook != 0 {
        // SAFETY: only `set_int80_hook` writes this atomic and it always stores
        // a valid `Int80Hook` converted from a function pointer. The acquire
        // load pairs with the release store, so the pointed-to code is visible.
        let hook: Int80Hook = unsafe { core::mem::transmute(raw_hook) };
        hook(frame);
        return;
    }

    let result_slot = decode_result_slot(ENTRY_LAYOUT_REGS.load(Ordering::Acquire));
    result_slot.write(frame, KernelError::NotSupported.as_status() as u64);
}

fn halt() -> ! {
    #[cfg(all(target_arch = "x86_64", not(test)))]
    loop {
        // SAFETY: a null frame parks the CPU with interrupts masked.
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
    #[cfg(not(all(target_arch = "x86_64", not(test))))]
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(all(target_arch = "x86_64", not(test)))]
core::arch::global_asm!(
    r#"
    .text

    .global x86_64_syscall_entry
x86_64_syscall_entry:
    swapgs
    mov qword ptr gs:[0], rsp
    mov rsp, qword ptr gs:[8]

    /* FMASK clears AC and IF on entry; the kernel keeps AC clear and copies
       validated user pages through supervisor aliases (SMAP stays active). */

    /* Build the canonical InterruptFrame, highest address first:
       ss, rsp, rflags, cs, rip, error, vector, rax, rbx, rcx, rdx, rsi,
       rdi, rbp, r8, r9, r10, r11, r12, r13, r14, r15.
       The original r11 (user RFLAGS) and rcx (user RIP) go into their own
       fields before the register slots are zeroed. 22 pushes = 176 bytes. */
    push 0x1b                 /* USER_DATA_SELECTOR (ss) */
    push qword ptr gs:[0]     /* user RSP */
    push r11                  /* user RFLAGS */
    push 0x23                 /* USER_CODE_SELECTOR (cs) */
    push rcx                  /* user RIP */
    push 0                    /* error code */
    push 128                  /* syscall vector */
    push rax                  /* syscall number */
    push rbx
    push 0                    /* rcx clobbered by syscall */
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push 0                    /* r11 clobbered by syscall */
    push r12
    push r13
    push r14
    push r15

    /* Save the user FPU/SSE/AVX state before any Rust code can use SSE.
       The destination is a 64-byte aligned image in .bss. This runs after
       the GPRs are on the stack because selecting XSAVE uses EAX/EDX. */
    mov eax, dword ptr [rip + fpu_xcr0]
    test eax, eax
    jz 1f
    xor edx, edx
    xsave [rip + fpu_user_scratch]
    jmp 2f
1:
    fxsave [rip + fpu_user_scratch]
2:

    mov rdi, rsp
    call x86_64_syscall_dispatch
    mov rsp, rax
    swapgs

    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16               /* skip vector and error code */
    iretq
    "#
);

// SAFETY: the symbol is defined by the `global_asm!` block above; this
// declaration only names it so Rust can take its address.
#[cfg(all(target_arch = "x86_64", not(test)))]
unsafe extern "C" {
    fn x86_64_syscall_entry();
}

#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_EFER: u32 = 0xc000_0080;
#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_STAR: u32 = 0xc000_0081;
#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_LSTAR: u32 = 0xc000_0082;
#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_FMASK: u32 = 0xc000_0084;
#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_GS_BASE: u32 = 0xc000_0101;
#[cfg(all(target_arch = "x86_64", not(test)))]
const MSR_KERNEL_GS_BASE: u32 = 0xc000_0102;
#[cfg(all(target_arch = "x86_64", not(test)))]
const EFER_SCE: u64 = 1 << 0;

#[cfg(all(target_arch = "x86_64", not(test)))]
unsafe fn program_msrs(area: u64, fmask: u64) {
    // SAFETY: `rdmsr`/`wrmsr` are privileged instructions executed at CPL0
    // during boot. `EFER` is read back before setting SCE so unrelated feature
    // bits (NX, long mode, ...) are preserved.
    unsafe {
        let efer = read_msr(MSR_EFER);
        write_msr(MSR_EFER, efer | EFER_SCE);
        write_msr(MSR_STAR, STAR_VALUE);
        write_msr(MSR_LSTAR, entry_address());
        write_msr(MSR_FMASK, fmask);
        // User GS base is zero; the kernel area lives in KERNEL_GS_BASE and is
        // selected by `swapgs` on entry and exit.
        write_msr(MSR_GS_BASE, 0);
        write_msr(MSR_KERNEL_GS_BASE, area);
    }
}

#[cfg(all(target_arch = "x86_64", not(test)))]
unsafe fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: `rdmsr` reads the MSR selected by ECX into EDX:EAX. Reading these
    // architectural MSRs has no side effects.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((high as u64) << 32) | low as u64
}

#[cfg(all(target_arch = "x86_64", not(test)))]
unsafe fn write_msr(msr: u32, value: u64) {
    // SAFETY: `wrmsr` writes EDX:EAX into the MSR selected by ECX. The caller
    // only passes architectural MSRs with valid values for the current CPU.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    fn zeroed_frame() -> InterruptFrame {
        // SAFETY: `InterruptFrame` is `repr(C)` and contains only `u64`
        // fields, so an all-zero bit pattern is a valid value.
        unsafe { core::mem::zeroed() }
    }

    /// Serializes tests that touch the global handler, hook or GS area.
    static TEST_LOCK: SpinLock<()> = SpinLock::new(());

    static HOOK_FRAME: AtomicUsize = AtomicUsize::new(0);
    static HOOK_ARG: AtomicUsize = AtomicUsize::new(0);
    static PROBE_FRAME: AtomicUsize = AtomicUsize::new(0);
    static INT80_PROBE_FRAME: AtomicUsize = AtomicUsize::new(0);

    fn reset_globals() {
        HANDLER.store(0, Ordering::Release);
        EXIT_HOOK.store(0, Ordering::Release);
        INT80_HOOK.store(0, Ordering::Release);
        CURRENT_FRAME.store(0, Ordering::Release);
        set_entry_layout(SyscallEntryLayout::NEUTRAL);
    }

    fn int80_probe_hook(frame: &mut InterruptFrame) {
        INT80_PROBE_FRAME.store(frame as *mut InterruptFrame as usize, Ordering::Release);
        frame.rax = 0x5a;
    }

    fn sum_handler(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64 {
        (nr + a1 + a2 + a3 + a4 + a5 + a6) as i64
    }

    fn recording_exit_hook(frame: *mut InterruptFrame) -> *mut InterruptFrame {
        HOOK_ARG.store(frame as usize, Ordering::Release);
        HOOK_FRAME.load(Ordering::Acquire) as *mut InterruptFrame
    }

    fn frame_probe_handler(
        _nr: u64,
        _a1: u64,
        _a2: u64,
        _a3: u64,
        _a4: u64,
        _a5: u64,
        _a6: u64,
    ) -> i64 {
        PROBE_FRAME.store(
            current_frame().map_or(0, |frame| frame as usize),
            Ordering::Release,
        );
        7
    }

    #[test]
    fn syscall_frame_layout_matches_the_canonical_interrupt_frame() {
        assert_eq!(size_of::<SyscallFrame>(), 22 * 8);
        assert_eq!(frame_size(), 22 * 8);
        assert_eq!(offset_of!(SyscallFrame, r15), 0);
        assert_eq!(offset_of!(SyscallFrame, r14), 8);
        assert_eq!(offset_of!(SyscallFrame, r13), 16);
        assert_eq!(offset_of!(SyscallFrame, r12), 24);
        assert_eq!(offset_of!(SyscallFrame, r11), 32);
        assert_eq!(offset_of!(SyscallFrame, r10), 40);
        assert_eq!(offset_of!(SyscallFrame, r9), 48);
        assert_eq!(offset_of!(SyscallFrame, r8), 56);
        assert_eq!(offset_of!(SyscallFrame, rbp), 64);
        assert_eq!(offset_of!(SyscallFrame, rdi), 72);
        assert_eq!(offset_of!(SyscallFrame, rsi), 80);
        assert_eq!(offset_of!(SyscallFrame, rdx), 88);
        assert_eq!(offset_of!(SyscallFrame, rcx), 96);
        assert_eq!(offset_of!(SyscallFrame, rbx), 104);
        assert_eq!(offset_of!(SyscallFrame, rax), 112);
        assert_eq!(offset_of!(SyscallFrame, vector), 120);
        assert_eq!(offset_of!(SyscallFrame, error_code), 128);
        assert_eq!(offset_of!(SyscallFrame, rip), 136);
        assert_eq!(offset_of!(SyscallFrame, cs), 144);
        assert_eq!(offset_of!(SyscallFrame, rflags), 152);
        assert_eq!(offset_of!(SyscallFrame, rsp), 160);
        assert_eq!(offset_of!(SyscallFrame, ss), 168);
    }

    #[test]
    fn frame_accessors_use_rip_rflags_and_real_rcx_r11() {
        let mut frame = zeroed_frame();
        frame.rax = 42;
        frame.rdi = 1;
        frame.rsi = 2;
        frame.rdx = 3;
        frame.r10 = 4;
        frame.r8 = 5;
        frame.r9 = 6;
        // The syscall entry stores the real user RIP/RFLAGS in their own
        // fields and zeroes the clobbered register slots. A frame fabricated
        // with non-zero rcx/r11 models an interrupted task, not a syscall.
        frame.rcx = 0x1111;
        frame.r11 = 0x2222;
        frame.rip = 0x0040_1234;
        frame.rflags = 0x202;
        frame.rsp = 0x007f_0000;
        frame.cs = USER_CODE_SELECTOR as u64;
        frame.ss = USER_DATA_SELECTOR as u64;
        frame.vector = 128;

        assert_eq!(frame.number(), 42);
        assert_eq!(frame.args(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(frame.user_rip(), 0x0040_1234);
        assert_eq!(frame.user_rflags(), 0x202);
        assert_eq!(frame.user_rsp(), 0x007f_0000);
        assert!(frame.is_user());

        let neutral = KernelError::NotSupported.as_status();
        frame.set_result(neutral);
        assert_eq!(frame.rax, neutral as u64);
    }

    #[test]
    fn star_and_neutral_fmask_encoding() {
        assert_eq!(STAR_VALUE, 0x0010_0008_0000_0000);
        // The high half is still consistent with the user selectors even though
        // the return path is `iretq`.
        let user_cs = (((STAR_VALUE >> 48) as u16) + 16) | 3;
        let user_ss = (((STAR_VALUE >> 48) as u16) + 8) | 3;
        assert_eq!(user_cs, USER_CODE_SELECTOR);
        assert_eq!(user_ss, USER_DATA_SELECTOR);

        let defined = 0x100 | 0x200 | 0x400 | 0x3000 | 0x4000 | 0x1_0000 | 0x4_0000 | 0x20_0000;
        assert_eq!(NEUTRAL_FMASK, defined);
        assert_eq!(SyscallEntryLayout::NEUTRAL.fmask, NEUTRAL_FMASK);
        assert_eq!(entry_layout(), SyscallEntryLayout::NEUTRAL);
    }

    #[test]
    fn entry_layout_selects_registers_and_result_slot() {
        let mut frame = zeroed_frame();
        frame.rax = 7;
        frame.rdi = 1;
        frame.rsi = 2;
        frame.rdx = 3;
        frame.r10 = 4;
        frame.r8 = 5;
        frame.r9 = 6;
        let neutral = SyscallEntryLayout::NEUTRAL;
        assert_eq!(neutral.number(&frame), 7);
        assert_eq!(neutral.args(&frame), [1, 2, 3, 4, 5, 6]);
        neutral.write_result(&mut frame, -3);
        assert_eq!(frame.rax, (-3i64) as u64);

        let custom = SyscallEntryLayout {
            number: RegisterSlot::Rbx,
            args: [
                RegisterSlot::Rbp,
                RegisterSlot::Rcx,
                RegisterSlot::R11,
                RegisterSlot::R12,
                RegisterSlot::R13,
                RegisterSlot::R14,
            ],
            result: RegisterSlot::R15,
            fmask: NEUTRAL_FMASK,
        };
        let mut other = zeroed_frame();
        other.rbx = 9;
        other.rbp = 10;
        other.rcx = 11;
        other.r11 = 12;
        other.r12 = 13;
        other.r13 = 14;
        other.r14 = 15;
        assert_eq!(custom.number(&other), 9);
        assert_eq!(custom.args(&other), [10, 11, 12, 13, 14, 15]);
        custom.write_result(&mut other, 42);
        assert_eq!(other.r15, 42);
    }

    #[cfg(not(all(target_arch = "x86_64", not(test))))]
    #[test]
    fn entry_address_is_zero_on_host() {
        assert_eq!(entry_address(), 0);
    }

    #[test]
    fn init_prepares_the_gs_area_and_stack() {
        let _guard = TEST_LOCK.lock();
        init();
        init();

        let top = stack_top();
        assert_eq!(top % 16, 0);
        assert_eq!(
            top,
            SYSCALL_STACK.0.get() as u64 + SYSCALL_STACK_SIZE as u64
        );
        assert_eq!(SYSCALL_STACK_SIZE, 16 * 1024);

        // SAFETY: `init` completed and host tests never execute the assembly
        // entry, so the area is stable while it is inspected.
        let area = unsafe { &*SYSCALL_AREA.0.get() };
        assert_eq!(area.kernel_rsp, top);
        assert_eq!(area_address(), SYSCALL_AREA.0.get() as u64);
        // SAFETY: same as above; only the host test reads `user_rsp`.
        assert_eq!(unsafe { *area.user_rsp.get() }, 0);
    }

    #[test]
    fn handler_registration_and_dispatch() {
        let _guard = TEST_LOCK.lock();
        reset_globals();

        // Without a handler the bridge reports the neutral error status.
        let mut int80 = zeroed_frame();
        int80.rax = 0xdead;
        dispatch_int80(&mut int80);
        assert_eq!(int80.rax as i64, KernelError::NotSupported.as_status());

        // Without a personality hook the bridge stays neutral even when a
        // native handler is registered.
        set_handler(sum_handler);
        let mut int80 = zeroed_frame();
        int80.rax = 1;
        int80.rbx = 2;
        int80.rcx = 3;
        int80.rdx = 4;
        dispatch_int80(&mut int80);
        assert_eq!(int80.rax as i64, KernelError::NotSupported.as_status());

        // Neutral entry: number = rax, args = rdi, rsi, rdx, r10, r8, r9.
        let mut native = zeroed_frame();
        native.rax = 10;
        native.rdi = 1;
        native.rsi = 2;
        native.rdx = 3;
        native.r10 = 4;
        native.r8 = 5;
        native.r9 = 6;
        native.rip = 0x0040_0000;
        native.rflags = 0x202;
        native.rsp = 0x007f_f000;
        native.cs = USER_CODE_SELECTOR as u64;
        native.ss = USER_DATA_SELECTOR as u64;
        native.vector = 128;
        // SAFETY: the frame has the exact layout produced by the entry stub
        // and stays alive for the duration of the call.
        let returned = unsafe { x86_64_syscall_dispatch(&mut native) };
        assert_eq!(returned, &mut native as *mut InterruptFrame);
        assert_eq!(native.rax, 31);
        assert_eq!(native.user_rip(), 0x0040_0000);
        assert_eq!(native.user_rflags(), 0x202);
        assert_eq!(native.user_rsp(), 0x007f_f000);

        reset_globals();
    }

    #[test]
    fn configured_layout_changes_dispatch_register_convention() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        let custom = SyscallEntryLayout {
            number: RegisterSlot::Rbx,
            args: [
                RegisterSlot::Rbp,
                RegisterSlot::Rcx,
                RegisterSlot::R11,
                RegisterSlot::R12,
                RegisterSlot::R13,
                RegisterSlot::R14,
            ],
            result: RegisterSlot::R15,
            fmask: NEUTRAL_FMASK,
        };
        set_entry_layout(custom);
        assert_eq!(entry_layout(), custom);
        set_handler(sum_handler);
        let mut frame = zeroed_frame();
        frame.rbx = 10;
        frame.rbp = 1;
        frame.rcx = 2;
        frame.r11 = 3;
        frame.r12 = 4;
        frame.r13 = 5;
        frame.r14 = 6;
        // SAFETY: the frame has the canonical layout and stays alive.
        let returned = unsafe { x86_64_syscall_dispatch(&mut frame) };
        assert_eq!(returned, &mut frame as *mut InterruptFrame);
        // 10 + 1..6 = 31, written to the configured result slot.
        assert_eq!(frame.r15, 31);
        assert_eq!(frame.rax, 0);
        reset_globals();
    }

    #[test]
    fn entry_layout_defaults_to_neutral_after_reset() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        assert_eq!(entry_layout(), SyscallEntryLayout::NEUTRAL);
        assert_eq!(entry_layout().fmask, NEUTRAL_FMASK);
        assert_eq!(
            decode_register_layout(ENTRY_LAYOUT_REGS.load(Ordering::Acquire)),
            (
                RegisterSlot::Rax,
                SyscallEntryLayout::NEUTRAL.args,
                RegisterSlot::Rax
            )
        );
    }

    #[test]
    fn entry_layout_snapshot_roundtrips_every_register_slot() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        let slots = [
            RegisterSlot::R15,
            RegisterSlot::R14,
            RegisterSlot::R13,
            RegisterSlot::R12,
            RegisterSlot::R11,
            RegisterSlot::R10,
            RegisterSlot::R9,
            RegisterSlot::R8,
            RegisterSlot::Rbp,
            RegisterSlot::Rdi,
            RegisterSlot::Rsi,
            RegisterSlot::Rdx,
            RegisterSlot::Rcx,
            RegisterSlot::Rbx,
            RegisterSlot::Rax,
        ];
        for (index, number) in slots.iter().enumerate() {
            let layout = SyscallEntryLayout {
                number: *number,
                args: [
                    slots[(index + 1) % slots.len()],
                    slots[(index + 2) % slots.len()],
                    slots[(index + 3) % slots.len()],
                    slots[(index + 4) % slots.len()],
                    slots[(index + 5) % slots.len()],
                    slots[(index + 6) % slots.len()],
                ],
                result: slots[(index + 7) % slots.len()],
                fmask: 0x0025_7fd5 ^ index as u64,
            };
            set_entry_layout(layout);
            assert_eq!(entry_layout(), layout);
            let packed = layout.pack_registers();
            assert_eq!(
                decode_register_layout(packed),
                (layout.number, layout.args, layout.result)
            );
            assert_eq!(
                decode_result_slot(packed),
                layout.result,
                "result slot {index}"
            );
        }
        reset_globals();
    }

    #[test]
    fn set_frame_result_follows_the_configured_result_slot() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        let custom = SyscallEntryLayout {
            number: RegisterSlot::Rax,
            args: SyscallEntryLayout::NEUTRAL.args,
            result: RegisterSlot::R15,
            fmask: NEUTRAL_FMASK,
        };
        set_entry_layout(custom);
        let mut frame = zeroed_frame();
        frame.rax = 0x11;
        frame.r15 = 0x22;
        set_frame_result(&mut frame, -38);
        assert_eq!(frame.r15, (-38i64) as u64);
        assert_eq!(frame.rax, 0x11);

        set_frame_result(core::ptr::null_mut(), 7);

        reset_globals();
        assert_eq!(entry_layout(), SyscallEntryLayout::NEUTRAL);
        set_frame_result(&mut frame, 9);
        assert_eq!(frame.rax, 9);
        assert_eq!(frame.r15, (-38i64) as u64);
    }

    #[test]
    fn int80_hook_receives_the_frame() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        INT80_PROBE_FRAME.store(0, Ordering::Release);

        // A registered hook takes precedence over the generic handler.
        set_handler(sum_handler);
        set_int80_hook(int80_probe_hook);

        let mut frame = zeroed_frame();
        frame.rax = 1;
        frame.rbx = 2;
        frame.rcx = 3;
        frame.rdx = 4;
        dispatch_int80(&mut frame);
        assert_eq!(
            INT80_PROBE_FRAME.load(Ordering::Acquire),
            &mut frame as *mut InterruptFrame as usize
        );
        assert_eq!(frame.rax, 0x5a);

        // Clearing the hook returns to the neutral fallback.
        clear_int80_hook();
        frame.rax = 1;
        dispatch_int80(&mut frame);
        assert_eq!(frame.rax as i64, KernelError::NotSupported.as_status());

        reset_globals();
    }

    #[test]
    fn int80_without_hook_or_handler_is_neutral() {
        let _guard = TEST_LOCK.lock();
        reset_globals();

        let mut frame = zeroed_frame();
        frame.rax = 0xdead;
        dispatch_int80(&mut frame);
        assert_eq!(frame.rax as i64, KernelError::NotSupported.as_status());

        reset_globals();
    }

    #[test]
    fn default_exit_hook_is_identity() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        init();

        let mut frame = zeroed_frame();
        frame.rax = 0xdead;
        // SAFETY: the frame has the exact layout produced by the entry stub
        // and stays alive for the duration of the call.
        let returned = unsafe { x86_64_syscall_dispatch(&mut frame) };
        assert_eq!(returned, &mut frame as *mut InterruptFrame);
        assert_eq!(frame.rax as i64, KernelError::NotSupported.as_status());
        assert!(current_frame().is_none());

        reset_globals();
    }

    #[test]
    fn exit_hook_can_return_another_frame() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        init();

        let mut frame = zeroed_frame();
        frame.rax = 0xdead;
        let mut replacement = zeroed_frame();
        replacement.rip = 0x0040_1234;
        replacement.rcx = 0x55;

        HOOK_FRAME.store(
            &mut replacement as *mut InterruptFrame as usize,
            Ordering::Release,
        );
        set_exit_hook(recording_exit_hook);

        // SAFETY: the source frame has the exact layout produced by the entry
        // stub and both frames stay alive for the duration of the call.
        let returned = unsafe { x86_64_syscall_dispatch(&mut frame) };

        assert_eq!(returned, &mut replacement as *mut InterruptFrame);
        assert_eq!(
            HOOK_ARG.load(Ordering::Acquire),
            &mut frame as *mut InterruptFrame as usize
        );
        assert_eq!(frame.rax as i64, KernelError::NotSupported.as_status());
        assert!(current_frame().is_none());

        reset_globals();
    }

    #[test]
    fn current_frame_is_visible_to_the_handler() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        init();
        assert!(current_frame().is_none());

        set_handler(frame_probe_handler);
        let mut frame = zeroed_frame();
        frame.rax = 1;
        // SAFETY: the frame has the exact layout produced by the entry stub
        // and stays alive for the duration of the call.
        let returned = unsafe { x86_64_syscall_dispatch(&mut frame) };

        assert_eq!(returned, &mut frame as *mut InterruptFrame);
        assert_eq!(
            PROBE_FRAME.load(Ordering::Acquire),
            &mut frame as *mut InterruptFrame as usize
        );
        assert_eq!(frame.rax, 7);
        assert!(current_frame().is_none());

        reset_globals();
    }

    #[test]
    fn set_frame_result_ignores_null_and_updates_rax() {
        let mut frame = zeroed_frame();
        frame.rax = 1;
        frame.rdi = 0x11;
        frame.rip = 0x0040_1234;
        frame.rflags = 0x202;
        frame.rsp = 0x007f_0000;

        let neutral = KernelError::NotSupported.as_status();
        set_frame_result(&mut frame, neutral);
        assert_eq!(frame.rax, neutral as u64);
        set_frame_result(core::ptr::null_mut(), 0);
    }

    #[test]
    fn frame_cs_is_read_without_the_full_frame() {
        let mut frame = zeroed_frame();
        frame.cs = USER_CODE_SELECTOR as u64;
        assert_eq!(read_frame_cs(&mut frame), Some(frame.cs));
        assert_eq!(read_frame_cs(core::ptr::null_mut()), None);
    }

    #[test]
    fn read_and_write_frame_roundtrip() {
        let mut frame = zeroed_frame();
        frame.rdi = 0x11;
        frame.rdx = 0x33;
        frame.rcx = 0x44;
        frame.r11 = 0x55;
        frame.rip = 0x0040_1234;
        frame.rflags = 0x202;
        frame.rsp = 0x007f_0000;

        let copy = read_frame(&mut frame).expect("read_frame");
        assert_eq!(copy, frame);

        let mut replacement = zeroed_frame();
        replacement.rax = 0x55;
        replacement.rip = 0x0040_2000;
        replacement.rsp = 0x007f_f000;
        assert!(write_frame(&mut frame, &replacement));
        assert_eq!(frame, replacement);

        assert!(read_frame(core::ptr::null_mut()).is_none());
        assert!(!write_frame(core::ptr::null_mut(), &replacement));
    }

    #[test]
    fn reset_frame_for_exec_builds_a_clean_user_context() {
        let mut frame = InterruptFrame {
            r15: 0x1,
            r14: 0x2,
            r13: 0x3,
            r12: 0x4,
            r11: 0x5,
            r10: 0x6,
            r9: 0x7,
            r8: 0x8,
            rbp: 0x9,
            rdi: 0xa,
            rsi: 0xb,
            rdx: 0xc,
            rcx: 0xd,
            rbx: 0xe,
            rax: 0xf,
            vector: 128,
            error_code: 0x10,
            rip: 0x11,
            cs: 0x12,
            rflags: 0x13,
            rsp: 0x14,
            ss: 0x15,
        };
        let entry = 0x0040_1000;
        let stack_top = 0x007f_f000;

        assert!(reset_frame_for_exec(&mut frame, entry, stack_top));
        assert_eq!(
            frame,
            InterruptFrame {
                r15: 0,
                r14: 0,
                r13: 0,
                r12: 0,
                r11: 0,
                r10: 0,
                r9: 0,
                r8: 0,
                rbp: 0,
                rdi: 0,
                rsi: 0,
                rdx: 0,
                rcx: 0,
                rbx: 0,
                rax: 0,
                vector: 0,
                error_code: 0,
                rip: entry,
                cs: USER_CODE_SELECTOR as u64,
                rflags: 0x202,
                rsp: stack_top,
                ss: USER_DATA_SELECTOR as u64,
            }
        );
    }

    #[test]
    fn reset_frame_for_exec_rejects_invalid_arguments() {
        let mut frame = zeroed_frame();
        frame.rax = 0x55;

        assert!(!reset_frame_for_exec(
            core::ptr::null_mut(),
            0x0040_1000,
            0x007f_f000
        ));
        assert!(!reset_frame_for_exec(&mut frame, 0, 0x007f_f000));
        assert!(!reset_frame_for_exec(&mut frame, 0x0040_1000, 0));
        assert!(!reset_frame_for_exec(&mut frame, 0x0040_1000, 0x007f_f008));
        assert_eq!(frame.rax, 0x55);
    }

    #[test]
    fn child_stack_pool_is_aligned_and_distinct() {
        assert_eq!(CHILD_STACK_COUNT, 31);
        assert_eq!(CHILD_STACK_PROCESS_LIMIT, 256);
        let first = child_stack_top(0).expect("first child stack");
        let second = child_stack_top(1).expect("second child stack");
        assert_eq!(first % 16, 0);
        assert_eq!(second % 16, 0);
        assert_eq!(second - first, CHILD_STACK_SIZE as u64);
        let last = child_stack_top(CHILD_STACK_COUNT - 1).expect("last child stack");
        assert_eq!(last % 16, 0);
        let mut previous = first;
        for index in 1..CHILD_STACK_COUNT {
            let top = child_stack_top(index).expect("child stack in range");
            assert_eq!(top - previous, CHILD_STACK_SIZE as u64);
            previous = top;
        }
        assert_eq!(child_stack_top(CHILD_STACK_COUNT), None);
    }

    #[test]
    fn kernel_stack_roundtrip() {
        let _guard = TEST_LOCK.lock();
        init();

        let original = kernel_stack_top();
        assert_eq!(original, stack_top());
        set_kernel_stack(0x1234_5000);
        assert_eq!(kernel_stack_top(), 0x1234_5000);
        set_kernel_stack(original);
        assert_eq!(kernel_stack_top(), original);
    }
}
