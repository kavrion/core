# kernel-core — estructura del repositorio

Referencia de "qué hay y dónde va cada cosa" en el TCB. Se actualiza al crear o
mover módulos, al cambiar APIs y al cerrar cada fase. Los contratos y el diseño
se detallan en [`tecnica.md`](tecnica.md) y sus documentos de
[`tecnica/`](tecnica/); este documento se centra en la organización física y en
la frontera de confianza.

## 1. Vista general

`kernel-core` (repositorio `repos/core`) es un crate `no_std` (con `alloc`)
que compila para `x86_64-unknown-none` y para host en tests. El `unsafe`
estructural del kernel vive aquí, con `// SAFETY:` y una API segura alrededor;
`kernel` mantiene excepciones documentadas en init/userland. No depende de
servicios ni de capas ABI Linux/nativas: su contrato neutral es `kavrion-abi`
(`repos/abi`). Los tests de host viven en `src/` (incluidos `src/kma/tests/` y
`src/user_space/tests.rs`) y en `tests/architecture.rs` (grafo de dependencias
y frontera de tokens ABI); no hay carpeta `scripts/` ni `benches/`. Los smokes
de guest viven en `repos/tests`.

```text
repos/core/
├── Cargo.toml              # package kernel-core; dependencias (kavrion-abi, kernel-boot, kma)
├── rust-toolchain.toml     # Rust 1.100.0 y targets
├── README.md               # índice de documentación
├── LICENSE / NOTICE        # Doble licencia GPL-3.0-or-later/comercial y atribución
├── docs/
│   ├── README.md           # portal de documentación
│   ├── 01-proposito.md     # propósito y alcance
│   ├── 02-modulos.md       # mapa de módulos
│   ├── 03-syscalls-y-excepciones.md
│   ├── 04-memoria-y-address-spaces.md
│   ├── 05-framebuffer.md
│   ├── 06-reglas.md
│   ├── 07-estado-y-build.md
│   ├── 08-licencia-y-referencias.md
│   ├── tecnica.md          # índice técnico por dominio
│   ├── tecnica/
│   │   ├── 01-frontera-y-modulos.md
│   │   ├── 02-paging-frames-dma.md
│   │   ├── 03-cpu-irq-fpu-syscall.md
│   │   ├── 04-inicializacion-seguridad-testing.md
│   │   ├── 05-kma-m0.md
│   │   └── 06-kma-m3.md
│   └── estructura.md       # este documento
├── tests/
│   └── architecture.rs     # 29 tests: grafo (7 servicios + kernel-services), features, imports reales y restos extraídos
└── src/
    ├── lib.rs              # raíz: módulos, re-exports y CORE_VERSION
    ├── arch.rs             # fachada de arquitectura
    ├── arch/x86_64/
    │   ├── mod.rs          # init de GDT/TSS/IDT/FPU, constantes y re-exports
    │   ├── gdt.rs          # GDT y selectores
    │   ├── tss.rs          # TSS, RSP0 e IST1
    │   ├── idt.rs          # IDT de 256 entradas
    │   ├── exceptions.rs   # stubs, InterruptFrame y dispatcher
    │   ├── syscall.rs      # entrada syscall/int 0x80, frame y hooks
    │   ├── timer.rs        # LAPIC timer, vector 32, tick y reloj monótono
    │   ├── clock.rs        # TSC calibrado con PIT: frecuencia y tiempo monótono
    │   ├── apic.rs         # MMIO del LAPIC, ICR e IPIs
    │   ├── smp/
    │   │   ├── mod.rs      # parking, stacks, IPIs y ap_entry
    │   │   └── trampoline.rs # imagen del trampoline y página RX
    │   ├── port.rs         # in/out para I/O BAR legacy
    │   └── user.rs         # entrada a ring 3
    ├── paging.rs           # builder de page tables y ventana baja (compat)
    ├── user_space.rs       # region alta, clone/clear/destroy, validacion PTE y write_user_bytes
    ├── user_copy.rs        # copias usuario fault-tolerant/direct-map y validacion USER
    ├── phys.rs             # acceso fisico supervisado read/write/zero_identity/direct
    ├── mmio_mapper.rs      # MmioMapper sobre tablas activas (ventana 64 MiB + hook)
    ├── user_space/
    │   ├── tests.rs        # tests host de address spaces
    │   └── tests/support.rs# mocks de tablas/frames
    ├── frame.rs            # frame allocator bitmap y contadores
    ├── dma.rs              # buffers DMA contiguos
    ├── mmio.rs             # ventanas MMIO validadas y seam de mapeo
    ├── mmio_tests.rs       # tests host de claims, acceso y mapeo
    ├── fb.rs               # ventana validada del framebuffer GOP
    ├── fpu.rs              # FXSAVE/FXRSTOR y scratch por tarea
    ├── cpu.rs              # CPU id, hlt, TSC, CR3, FS base y features
    ├── irq.rs              # máscaras, IrqGuard e InterruptController
    ├── mem.rs              # direcciones, Frame/Page/PageFlags y traits
    ├── sync.rs             # SpinLock y Once
    ├── task.rs             # Task, Context, TaskState y Scheduler
    ├── time.rs             # Duration, Instant, ClockSource y Timer
    ├── console.rs          # trait Console y NullConsole
    ├── kma/
    │   ├── mod.rs          # KMA: constantes, contexto, descriptor y re-exports
    │   ├── error.rs        # KmaLoadError/KmaManagerError y reports
    │   ├── exports.rs      # keyring, exports congelados y DefaultExports
    │   ├── quotas.rs       # KmaQuotas y KmaQuotaError
    │   ├── registry.rs     # KmaRegistry: dependencias, refs, generaciones y cuotas
    │   ├── stats.rs        # KmaStats, KmaEvent, KmaEventLog y logs
    │   ├── loader.rs       # slots KMA, W^X, teardown de page tables y run one-shot
    │   ├── manager.rs      # KmaManager: ciclo de vida persistente M3
    │   └── tests/          # tests host de loader, registry, manager, cuotas, telemetría y fuzz
    ├── kma_image.rs        # KMA: plan de secciones, copia, relocaciones y descriptor
    ├── error.rs            # KernelError/KernelResult como alias de KvError/KvResult (sin errno Linux)
    ├── pe.rs               # parser PE/COFF para mapear la imagen UEFI
    └── policy.rs           # política configurable de W^X (Strict/AllowUser)
```

## 2. Responsabilidad de cada archivo

Las marcas **[TCB crítico]** y **[asm]** indican código que no debe modularizarse
sin tests y revisión: entrada/salida de CPU, descriptor tables, context switch,
paging core, frame allocator o FPU.

### Raíz y fachada

| Archivo | Responsabilidad | Notas |
|---|---|---|
| `src/lib.rs` | Declara los módulos, re-exporta `KernelError`/`KernelResult`, `kernel_boot` y `CORE_VERSION`. | Punto de entrada; no debe contener lógica. |
| `src/arch.rs` | Fachada neutral de arquitectura: `early_init()`/`init()`, `TaskFrame`, `USER_BASE`/`USER_LIMIT`, helpers de frame/timer/TSS, hooks, reloj monótono e interrupciones; también expone `x86_64`. | Los servicios consumen esta fachada y no importan `kernel_core::arch::x86_64`; el resto del kernel no debe asumir detalles x86 fuera de `arch/`. |
| `src/arch/x86_64/mod.rs` | `init()`: TSS, GDT, `ltr`, IDT, `fpu::init`; constantes (`KERNEL_BASE`, `USER_TOP`, `PAGE_SIZE`) y re-exports de GDT/IDT/excepciones/timer. `interrupts` re-exporta `irq`. | Orden de arranque crítico: no habilitar IRQs hasta que el timer/IDT estén listos. |

### Arquitectura x86_64

| Archivo | Responsabilidad | Notas |
|---|---|---|
| `src/arch/x86_64/gdt.rs` | GDT plana de 7 entradas, selectores kernel/user y carga de `lgdt` en bare metal. | **[TCB crítico]** Los selectores deben coincidir con `STAR` y el TSS. |
| `src/arch/x86_64/tss.rs` | TSS de 64 bits, `RSP0` (pila de kernel) e IST1 (doble falta); `set_rsp0`, `set_kernel_stack`, `set_ist1`. | **[TCB crítico]** Un `RSP0` inválido cuelga la entrada a ring 0. |
| `src/arch/x86_64/idt.rs` | IDT de 256 entradas; excepciones 0..=31 presentes, vector 8 con IST1; `init` instala además el timer (32) y el gate `0x80`; carga de `lidt`. | **[TCB crítico]** El resto de vectores sigue no presente; no habilitar IRQs antes de instalar la IDT. |
| `src/arch/x86_64/exceptions.rs` | Stubs `isr0..isr31`, `isr32` e `isr128`; `InterruptFrame` canónico de 22 `u64`; `exception_dispatch`, `exception_name` y `has_error_code`. | **[asm] [TCB crítico]** El frame es el contrato compartido con `syscall` y el scheduler. No cambiar el orden ni el tamaño sin tocar ambos stubs y los tests. |
| `src/arch/x86_64/syscall.rs` | Entrada `syscall` (MSRs, área GS, pila estática, FXSAVE), `SyscallEntryLayout`/`RegisterSlot` (`NEUTRAL`, `set_entry_layout`/`entry_layout`), `int 0x80` con `Int80Hook`/`set_int80_hook`/`clear_int80_hook` y fallback neutral `NotSupported.as_status()` en el registro de resultado configurado, `InterruptFrame`/`SyscallFrame`, handler/hook, `current_frame`, `read/write/reset_frame`, `set_frame_result`, `dispatch_int80` y pool fijo de 31 pilas hijas tempranas (`CHILD_STACK_PROCESS_LIMIT = 256`; `kernel-services` usa `MAX_PROCESSES = 2048`). | **[asm] [TCB crítico]** Mantiene `rcx`/`r11` reales y el retorno por `iretq`; el hook de salida puede cambiar de tarea. Sin convención ni constantes Linux en el core: las instala la personalidad mediante el layout y el hook. |
| `src/arch/x86_64/timer.rs` | LAPIC timer periódico, vector 32, contador `ticks()`, EOI, `wait_ticks`, `TimerHook` y `monotonic_nanos`/`monotonic_duration` con fallback nominal (`NOMINAL_TICKS_PER_SEC = 100`). | **[TCB crítico]** `init` calibra el TSC (`clock::init`) con IF=0; el tick LAPIC sigue sin calibrar para scheduling y el hook solo debe desalojar ring 3. |
| `src/arch/x86_64/clock.rs` | Reloj monótono TSC: `read_tsc` con `lfence`, `frequency_from_samples` puro, calibración contra PIT canal 2 (ventana de 10 ms) y `elapsed_nanos`/`elapsed_duration`. | **[TCB crítico]** Solo compila PIT/TSC en bare metal; host devuelve `None`/`Unsupported`. Rango aceptado 1 MHz..100 GHz; TSC asumido invariante y uniprocesador. |
| `src/arch/x86_64/apic.rs` | Acceso MMIO volátil al LAPIC: enable, timer periódico, EOI, id, ESR e ICR (`send_init`/`send_startup`). | **[TCB crítico]** Las IPIs usan destino físico y el bit de delivery-status con presupuesto; no hay x2APIC. |
| `src/arch/x86_64/smp/{mod,trampoline}.rs` | Trampoline real-mode -> 32 -> 64 bits, selección de páginas bajas convencionales, stacks por AP, `make_low_page_executable`, `start_ap` (INIT-SIPI-SIPI) y contador `parked`. La etapa de 16 bits usa DS/ES/SS = CS con offsets de 16 bits (no una base lineal plana) para poder usar páginas por encima de 64 KiB. | **[TCB crítico]** El trampoline es una imagen de bytes con tests de host; la página baja se divide a 4K y solo las páginas de trampoline quedan RX. |
| `src/arch/x86_64/port.rs` | `inb/inw/inl`, `outb/outw/outl` para I/O BAR legacy. | **[TCB crítico]** Instrucciones privilegiadas; el llamador debe elegir puertos del kernel. En host son no-op. |
| `src/arch/x86_64/user.rs` | `enter(entry, stack_top)`: montaje de selectores de usuario y salto a ring 3. | **[asm] [TCB crítico]** Exige page tables, GDT y gate `0x80` ya instalados. |

### Memoria, DMA y framebuffer

| Archivo | Responsabilidad | Notas |
|---|---|---|
| `src/paging.rs` | `PageTableEntry` (incluido `SOFTWARE_SHARED`, bit 9), `PageTable`, `PageTableBuilder`, `PageTableMemory`, `FrameSource`, `FrameMemory`, `IdentityPageMemory`, `clone_user_window`, `clear_user_window`, `with_root`, identity/direct map y W^X. | **[TCB crítico]** ~1.8k líneas, por encima del límite duro; dividir en `paging/{entry,builder,clone,tests}`. El kernel usa `user_space` para las dos regiones. No escribe CR3. |
| `src/user_copy.rs` | Copias usuario/kernel de la TCB: `copy_from_user`, `copy_to_user`, `read_user_value`, `write_user_value`, validación de jerarquía USER, traducción y copia con `DirectMap` supervisor; fallback de host con `mincore`. | **[TCB crítico]** AC nunca queda fijado; fallos de usuario devuelven `EFAULT`/error tipado. |
| `src/phys.rs` | Acceso físico supervisado para tablas/MMIO: `read_identity`, `write_identity`, `zero_identity`, `zero_direct`, con comprobación de rango/overflow. | **[TCB crítico]** No acepta direcciones 0/desbordadas ni rangos fuera de RAM/MMIO válidos. |
| `src/mmio_mapper.rs` | Implementación `MmioMapper` de la TCB sobre `PageTableBuilder`/`IdentityPageMemory`: ventana virtual de 64 MiB, allocator de rangos y `set_frame_hook`; services registra el callback de frames. | **[TCB crítico]** Único `unsafe impl MmioMapper` del árbol; conserva los mapeos hasta el final del kernel. |
| `src/user_space.rs` | Constantes de la región alta (64 GiB base, 4 GiB), `clone_user_space`, `clear_user_space`, `destroy_user_space`, `validate_user_range`, `protect_user_range`, `unmap_user_range`, `user_page_present`, `flush_tlb_range` y `write_user_bytes`. | **[TCB crítico]** Clona/libera tablas y frames privados de ambas regiones, respeta `SOFTWARE_SHARED` (no libera el frame del page cache) y nunca toca hojas supervisoras ni tablas de kernel. Tests host en `user_space/tests.rs`. |
| `src/frame.rs` | `BitmapFrameAllocator` sobre el memory map UEFI: `init`, `alloc_frame`, `alloc_contiguous`, `free_frame`, `reserve_range`, contadores de asignación/liberación/doble free. | **[TCB crítico]** Reserva el primer MiB; el hint next-fit y los runs contiguos son parte del contrato de `DmaBuffer`. |
| `src/dma.rs` | `DmaBuffer` contiguo sobre la identidad: `alloc`, `phys/frame/len`, slices y accesos volátiles con bounds checks; `read_u16` alineado sin fences por lectura para el polling de anillos virtio. | **[TCB crítico]** En host no hay identidad y los accesos devuelven `None`; no hay `Drop` ni liberación de frames. La carga alineada de `read_u16` no emite fences: el llamador debe ordenar con `fence(Acquire/SeqCst)` al observar un cambio o tras el bucle. |
| `src/mmio.rs` | `MmioRegion` valida base/longitud, reclama un rango físico único (máx. 32) y expone lectura/escritura volátil de 8/16/32/64 bits y slices; `MmioMapper` es el seam `unsafe` para mapear con page tables. `MmioAccess` abstrae el acceso para mocks. | **[TCB crítico]** Los accesos a registros usan `read_volatile`/`write_volatile` en bloques `unsafe` con `// SAFETY:`; `MmioMapper` es un trait `unsafe` y los slices de test usan `from_raw_parts`. `Drop` libera el claim pero no desmapea. `test_buffer` solo existe en `cfg(test)` o feature `host-test`. |
| `src/fb.rs` | `FbMem` valida `base`, geometría y overflow del framebuffer GOP; `with_mut` expone un prefijo mutable con bounds check; `from_test_buffer` (solo `cfg(test)`) respalda los tests de host con un `Vec<u8>`. | **[TCB crítico]** Único `unsafe` de framebuffer del árbol (`from_raw_parts_mut`); no es `Clone`/`Copy` y solo admite una ventana viva. |
| `src/mem.rs` | `PhysAddr`, `VirtAddr`, `Frame`, `Page`, `PageFlags` (incluido `SHARED`), `PAGE_SIZE`, traits `FrameAllocator`/`AddressSpace`. | Vocabulario estable; `PageFlags::is_wx` es la comprobación base de W^X y la decisión final la toma `src/policy.rs` (`WriteExecutePolicy`); `SHARED` marca páginas del page cache. |
| `src/policy.rs` | Política configurable de W^X: `WriteExecutePolicy::{Strict,AllowUser}`, `set_write_execute_policy`, `write_execute_policy`, `write_execute_allowed`, `check_write_execute`. | Default de librería `Strict`; `AllowUser` solo lo instala `abi-linux/src/linux_entry.rs` (relaja únicamente hojas `USER` y su capa VMA limita el W+X a anónimo privado). |
| `src/pe.rs` | Parser mínimo PE/COFF: cabeceras, secciones y flags `IMAGE_SCN_MEM_*`. | Solo para mapear la imagen UEFI con permisos; no valida ni carga binarios. |

### CPU, interrupciones, FPU y sincronización

| Archivo | Responsabilidad | Notas |
|---|---|---|
| `src/cpu.rs` | `CpuId`, `halt`, `rdtsc`, `read_rsp`, `read/write_cr3`, `read/write_fs_base`, `switch_address_space` y `CpuFeatures`. | **[TCB crítico]** MSR/CR3 son privilegiados; `CpuFeatures::detect` lee CPUID; `hardening::init` activa NX/WP/SMEP/SMAP y mantiene AC limpio. |
| `src/irq.rs` | `InterruptState`, `disable/enable/restore`, `IrqGuard`, `IrqNumber` e `InterruptController`. | En host es no-op; `IrqGuard` no debe usarse para dormir. |
| `src/fpu.rs` | `FpuState` de 512 bytes, `default_state`, `scratch_state`, `save_scratch_to`, `reset_scratch`, `restore`, `init` (CR0/CR4, FNINIT, FXSAVE) y símbolos de scratch para el asm. | **[asm] [TCB crítico]** Sin XSAVE/AVX; `OSXSAVE` se limpia para que AVX provoque `#UD` en vez de perderse. |
| `src/sync.rs` | `SpinLock`, `SpinLockGuard` y `Once`. | No es justo y no soporta PI; nunca dormir con el lock tomado. |
| `src/time.rs` | `Duration`, `Instant`, `ClockSource` y `Timer`. | Solo tipos/contratos; el reloj real y el tick están en `arch/x86_64/timer` y `kernel`. |
| `src/task.rs` | `TaskId`, `ThreadId`, `TaskState` (incluye `Stopped`), `Context`, `Task` y trait `Scheduler`. | Vocabulario; la política fair y la entrega de `SIGSTOP`/`SIGCONT` viven en `kernel` y este trait no se usa allí. |
| `src/console.rs` | Trait `Console`, `write_str` y `NullConsole`. | El driver serie concreto vive en `kernel`/`kernel-drivers`. |
| `src/kma/` | Cargador KMA M0-M3: `mod.rs` (constantes/layout), `error.rs` (errores/reports), `exports.rs` (keyring/exports), `quotas.rs` (límites), `registry.rs` (dependencias/refcount/generaciones/cuotas), `stats.rs` (stats/eventos/log), `loader.rs` (slots de 1 GiB, W^X, teardown, `run` one-shot) y `manager.rs` (`KmaManager`: carga/descarga persistente, rollback e instrumentación). | **[TCB crítico]** No reimplementa el parser ni el plan de imagen (viven en `kma_image.rs`). Verifica firma Ed25519/keyring/revocación e imports versionados antes de mapear. Cada módulo usa un slot de 1 GiB dentro del PML4 288; la descarga con refcount/quiescencia está probada en host con mocks, pero la quiescencia SMP real/TLB shootdown sigue pendiente de hardware/SMP; `repos/services/src/kma.rs` (reexportado por `kernel`) ya usa `KmaManager` en el arranque. Los `unsafe` de copia/llamada tienen `// SAFETY:`. |
| `src/kma_image.rs` | Plan de páginas por sección con base configurable y cuota de páginas, copia de `.text`/`.rodata`/`.data`/`.bss`/`.kma.meta`, aplicación de `R_X86_64_*` locales y validación de `kma_module`. | **Host-testeable**; solo usa `alloc`, `core` y `repos/libs/kma`. No toca page tables, CR3 ni ejecuta código del módulo. |
| `src/error.rs` | Re-exporta `KernelError`/`KernelResult` como alias de `kavrion_abi::error::{KvError, KvResult}`; estados de error propios de KNA-1, sin `errno` Linux ni mapeo POSIX. | Contrato neutral de errores del TCB compartido con servicios y personalidades; `NotSupported` no debe ocultarse como éxito. La traducción a `-errno` pertenece exclusivamente a `abi-linux`. |

## 3. Mapa de módulos y dependencias internas

```text
lib.rs
├── arch.rs -> x86_64
│   ├── gdt.rs / tss.rs / idt.rs -> sync
│   ├── exceptions.rs -> fpu, gdt, idt, timer, syscall (dispatch_int80)
│   ├── syscall.rs -> exceptions, fpu, gdt, tss, sync, cpu (halt)
│   ├── timer.rs -> apic, exceptions, cpu, irq, clock, time
│   ├── clock.rs -> time, port (PIT bare metal)
│   ├── apic.rs -> (MMIO puro)
│   ├── smp/mod.rs -> apic, gdt, idt, trampoline
│   ├── smp/trampoline.rs -> paging, mem, frame, port
│   ├── port.rs -> (asm puro)
│   └── user.rs -> gdt
├── paging.rs -> mem
├── user_space.rs -> mem, paging, arch (USER_BASE/LIMIT)
├── frame.rs -> mem, kernel-boot
├── dma.rs -> frame, mem
├── mmio.rs -> mem, sync, error (MmioMapper usa PageFlags)
├── fb.rs -> kernel-boot (FramebufferInfo), error
├── fpu.rs -> (asm/CR0/CR4)
├── cpu.rs -> arch
├── irq.rs -> (asm condicional)
├── mem.rs -> kernel-boot
├── sync.rs -> (atomics)
├── task.rs -> mem
├── time.rs -> (tipos)
├── console.rs -> (trait)
├── kma/ -> kma (crate), kma_image, paging, mem, user_space, frame, error
├── kma_image.rs -> kma (constantes/errores), mem
├── error.rs -> kavrion-abi (KvError/KvResult como KernelError/KernelResult)
└── pe.rs -> (parser)
```

Reglas:

- `arch/x86_64` puede usar el resto del TCB; el resto del TCB no debe depender
  de detalles internos de `arch` más allá de la fachada pública.
- `paging`/`frame`/`dma` no dependen de `arch`; reciben direcciones y frames.
- `kernel-core` no depende de `kernel`, `kernel-fs`, `kernel-net`,
  `kernel-drivers` ni `kernel-gfx`; sin ciclos. Tampoco depende de
  `abi-linux` ni `abi-native`: solo de `kavrion-abi`, `kernel-boot` y `kma`
  (librería pura del workspace en `repos/libs/kma`).
- Los servicios no reciben tipos x86 crudos: usan `mem`, `task`, `time`,
  `sync` y los wrappers de `arch`.

## 4. Dónde añadir código nuevo

| Cambio | Dónde | Pasos |
|---|---|---|
| Nueva API del TCB | `src/<modulo>.rs` o submódulo | Añade `pub mod` en `lib.rs`, expón una API segura, documenta el contrato y añade tests de host. Si el cambio es incompatible, sube `CORE_VERSION`. |
| Nueva primitiva de CPU/MSR | `src/cpu.rs` o `src/arch/x86_64/` | Mantén el `unsafe` encapsulado con `// SAFETY:`; en host debe ser no-op o devolver un valor documentado. Añade test si es lógica pura. |
| Nueva entrada de interrupción/excepción | `src/arch/x86_64/{exceptions,idt,timer}.rs` | **[asm]** No dividas el stub sin tests. Actualiza `InterruptFrame` y el stub `syscall` a la vez si cambia el layout. Prueba en QEMU/OVMF desde `repos/tests`. |
| Nuevo syscall entry o cambio de frame | `src/arch/x86_64/syscall.rs` | Mantén el mecanismo neutral, el retorno por `iretq` y `SyscallEntryLayout` configurable; no instales convenciones Linux aquí (las pone la personalidad). Añade tests de layout/hooks y smoke de guest. |
| Nuevo backend de page tables | `src/paging.rs` | Implementa `PageTableMemory`/`FrameSource`; no metas `unsafe` en el builder. Si el archivo crece, divide primero en `paging/`. |
| Nuevo allocator de frames | `src/frame.rs` o módulo nuevo | Implementa la misma contabilidad (`free_frames`, `reserve_range`, runs contiguos) y añade tests de borde (cero, sin espacio, cruce de palabra, primer MiB). |
| Nuevo buffer DMA | `src/dma.rs` | Mantén bounds checks con `checked_add`, volatile y fences; documenta si el dispositivo puede escribir y quién libera los frames. |
| Nuevo acceso al framebuffer | `src/fb.rs` | Valida base/geometría/overflow, limita el rango con `with_mut` y no añadas otro `from_raw_parts_mut`; la consola F4.0 consume esta API. |
| Nueva ventana MMIO | `src/mmio.rs` | Valida base/longitud, reclama el rango, mantén el puntero encapsulado y añade un test host con `test_buffer`; el mapeo real va por `MmioMapper` en `kernel`. |
| Nueva arquitectura | `src/arch/<arch>/` | Implementa la misma fachada (`early_init`/`init`, GDT/TSS/IDT/IRQ/timer/syscall) sin filtrar tipos x86 al resto del kernel. |
| Nueva fuente de reloj o calibración | `src/arch/x86_64/clock.rs` y `src/time.rs` | Mantén la conversión pura (ciclos, frecuencia, wrap) en `time.rs`, la calibración hardware en `clock.rs` y el fallback en `timer.rs`; añade tests host sin PIT/TSC reales. |
| Nuevo test host | `#[cfg(test)] mod tests` del archivo | Sin instrucciones privilegiadas ni QEMU; usa mocks de `PageTableMemory`/`FrameSource`. |

Checklist para tocar el TCB:

1. ¿La API pública es segura? Si no, documenta el contrato `unsafe` y el
   `// SAFETY:` de cada bloque.
2. ¿Se ejecuta en host? Aísla las instrucciones privilegiadas con
   `#[cfg(all(target_arch = "x86_64", not(test)))]` o un stub documentado.
3. ¿Cambia el layout de `InterruptFrame`, `FpuState`, `Tss` o `PageTableEntry`?
   Añade tests de `size_of`/`offset_of` y actualiza los stubs asm.
4. ¿Afecta a `kernel`? Actualiza `kernel` y sus docs en el mismo bloque; no
   dejes una API nueva sin consumidor documentado.
5. ¿Supera 600/800 líneas? Divide por responsabilidad antes de añadir más.

## 5. Dónde van los tests

- **Tests unitarios de host**: dentro de cada archivo con
  `#[cfg(test)] mod tests` o en submódulos de `tests/` (p. ej.
  `src/kma/tests/`). Se ejecutan con `cargo test -p kernel-core`.
- **Cobertura actual**: 252 tests de host en `src/` + 29 tests de arquitectura
  en `tests/architecture.rs` (verifican el grafo de manifiestos sobre los 7
  servicios —`kernel-core`, `kernel-fs`, `kernel-net`, `kernel-drivers`,
  `kernel-gfx`, `kernel-libs` y `kernel-services`—, que
  `kernel-core`/`kernel-fs`/`kernel-net` dependan de `kavrion-abi`, que
  `kernel-drivers` dependa solo de `kernel-core`, que ninguno de los 7
  servicios dependa de `kernel-abi`/`abi-linux`/`abi-native`, que `abi-linux`
  solo dependa de `kavrion-abi`/`kernel-core`/`kernel-services`, que la dep
  `abi-linux` de `kernel` sea `optional = true` y `default` contenga
  `abi-native` sin `abi-linux`, que la feature `abi-linux` active
  `dep:abi-linux`, que las fuentes de servicio no contengan los tokens
  `kernel_abi`/`abi_linux`/`abi_native` y que los manifiestos sean únicos y
  estén en el workspace). El guard escanea también `kernel-services`, elimina
  comentarios/`#[cfg(test)]`/archivos de test antes de comprobar tokens e
  imports reales, y fija los restos extraídos de la pasada de neutralización
  (default `Strict`, DRM master/auth, net wire/IFF, VFS mount/socket/state,
  sysfs/devfs/uevent, ext4 `dev_t`, tmpfs `mode`, 9P, gfx input/DRM, firmware,
  HID, fixtures gateadas, FD flags/block ioctls, direcciones pendientes y
  empaquetado neutral de device numbers). El reparto por
  archivo del corte anterior (orientativo; el total vigente es el de arriba) es:
  `paging` 21, `user_space` 19, `syscall` 18, `frame` 12, `fb` 12, `gdt` 5,
  `idt` 6, `clock` 3, `time` 6, `smp` 13, `mmio` 8, `kma` 41 (loader 19,
  manager 5, quotas 2, registry 10, telemetría 1, fuzz 4),
  `exceptions`/`cpu`/`dma`/`fpu` 4 cada uno, `apic`/`timer`/`ipi`/`msi`/`mod`/
  `percpu` 4 o menos y `console`/`error`/`irq`/`task`/`mem`/`pe`/`sync`/`tss`/
  `port` 1-3 cada uno (a fecha de esta revisión). `time` cubre conversiones de ciclos, saturación,
  frecuencia y wrap; `clock` cubre muestras TSC puras, rechazo de muestras
  vacías/implausibles y el comportamiento host sin calibración; `kma` cubre
  además lifecycle M3, W^X/teardown con mocks, cuotas, telemetría y fuzzing
  determinista de host.
- **Smokes de guest**: en `repos/tests` (boot, KMA-M0/M2, timer/preempt, FPU,
  señales, `mmap` file-backed con pins compartidos, job control, PTY, virtio,
  ext4 y overlay). Este repo no lanza QEMU.
- Los tests de host no ejecutan `hlt`, `cli`, `lgdt`, `lidt`, `wrmsr` ni
  `mov cr3`; las rutas privilegiadas se compilan solo en bare metal.

## 6. Artefactos generados

- `target/` (ignorado por `.gitignore`): salida de `cargo`.
- No hay binarios, imágenes ni artefactos versionados en este repo.
- La imagen UEFI y `esp/` se generan en el workspace con `cargo xtask`; no
  pertenecen a `kernel-core`.

## 7. Qué no debe entrar en este repo

- Política de scheduler, VFS, red, drivers, gfx o syscalls de servicio: van a
  `kernel-services` (`repos/services`), `kernel` y los crates de servicio
  (`kernel-fs`, `kernel-net`, `kernel-drivers`, `kernel-gfx`).
- Contrato neutral y primitivas compartidas: `kavrion-abi` (`repos/abi`).
  Structs/constantes/errno de Linux: `abi-linux` (`repos/abi-linux`), fuera de
  este crate y fuera de los servicios. Contrato de arranque: `kernel-boot`.
- Parsers reutilizables (cpio, ELF, ext4, AML, virtqueue): `kernel-libs` o
  `libs/`.
- Crates externos: `kernel-core` solo depende de `kavrion-abi`/`kernel-boot` y
  de la librería pura del workspace `repos/libs/kma`.
- `static mut`, estado global nuevo sin ciclo de vida, `unwrap`/`expect` fuera
  de tests y `todo!`/`unimplemented!`.
- `unsafe` fuera del TCB: este crate es el TCB, pero cada bloque debe tener su
  `// SAFETY:` y una API segura; no se acepta `unsafe` "por comodidad".
- Punteros o slices crudos al framebuffer: todo acceso pasa por
  `fb::FbMem::with_mut`; no se reconstruye `FramebufferInfo::base`.
- Artefactos de build, secretos, rutas absolutas locales o datos de entorno.

## 8. Notas de mantenimiento

- `src/paging.rs` (~1.8k líneas) y `src/arch/x86_64/syscall.rs` (~1.1k)
  superan el límite duro. El estándar exige dividirlos antes de añadir más
  responsabilidades; los cortes naturales son `paging/{entry,builder,clone,tests}`
  y `syscall/{frame,msr,asm,stack}`. `src/user_space.rs` ronda las 750 líneas y
  se acerca al límite blando.
- `src/arch/x86_64/{exceptions,syscall,gdt,tss,idt}.rs` y `src/fpu.rs` son
  asm/TCB crítico: cualquier cambio requiere tests de host, smoke de QEMU y
  revisión de la checklist de seguridad.
- `src/kma/` está dividido por responsabilidad (todos los archivos por debajo
  del límite blando); `tests/` concentra los tests de host KMA. La descarga
  segura de M3 está cubierta con mocks de page tables/frames; cualquier
  cambio de slots, teardown o cuotas debe mantener `cargo test -p kernel-core`
  y el smoke KMA sin ejecutar código de módulo en host.
- El layout de `InterruptFrame` (22 `u64`) es contrato compartido con `kernel`;
  si cambia, actualiza `kernel` y los documentos de `docs/tecnica/` en el mismo
  bloque.
- El reloj monótono (`arch/x86_64/clock.rs` + `timer::monotonic_*`) lee el TSC
  con `IF=0` y cae al tick LAPIC nominal de 100 Hz si la calibración con PIT
  falla. La entrada de syscall sigue sin `sti` (FMASK limpia IF); la
  integración pendiente en `kernel` debe usar `arch::monotonic_nanos`/
  `arch::monotonic_duration` para `CLOCK_MONOTONIC`/`CLOCK_REALTIME`, uptime y
  timestamps en lugar de `timer::ticks()`. Los deadlines de scheduling y
  `poll`/`timerfd` siguen en ticks LAPIC hasta calibrar también el tick.
- Los tests de `tests/architecture.rs` (29) son un ratchet de frontera y de
  neutralidad: si cualquiera de los 7 servicios (incluido `kernel-services`)
  empieza a depender de `kernel-abi`, `abi-linux` o `abi-native`, o importa
  `kernel_abi`/`abi_linux`/`abi_native` en código de producción, si `abi-linux`
  depende hacia fuera, si `kernel` deja de declarar `abi-linux` como opcional o
  lo activa en default, o si reaparecen semántica Linux o tablas wire en el
  lado neutral (un default de política distinto de `Strict`, DRM master/auth en
  gfx, tablas IFF/rtnetlink,
  parser uevent o catálogo Linux en fs, `dev_t` Linux, tmpfs `0o1777`, keymap en
  gfx, `/lib/firmware` en drivers, etc.), la suite falla. Mantén el grafo de
  `Cargo.toml` y este documento alineados.
- La documentación de este archivo debe actualizarse en el mismo bloque que
  cree o mueva un módulo; si no, el bloque no está terminado.
