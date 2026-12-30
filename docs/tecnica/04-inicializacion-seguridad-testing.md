# kernel-core — inicialización, seguridad y testing

Volver al [índice](../tecnica.md).

## 1. Orden de inicialización

1. `arch::early_init()`: GDT/TSS/IDT y `fpu::init()` (CR0/CR4, FNINIT,
   plantilla FXSAVE). Las page tables las construye `kernel` con
   `PageTableBuilder`; aquí solo se preparan las primitivas.
2. `arch::init_syscall()`: área GS, pila de syscall y MSRs (`STAR`/`LSTAR`/
   `FMASK`/`EFER.SCE`); después de GDT/TSS.
3. `hardening::init()` y `cpu::CpuFeatures::detect()` leen CPUID y activan
   `EFER.NXE`, `CR0.WP`, `CR4.SMEP` y `CR4.SMAP` cuando el hardware lo permite;
   el bit `AC` permanece a 0 y las copias usuario pasan por `user_copy`/direct
   map (ver `kernel: hardening nx=.. wp=.. smep=.. smap=.. ac=0`).
4. `sync`/`time`: relojes y locks. Al llamar `arch::init_timer` (en `kernel`,
   antes de habilitar IRQs), `timer::init` calibra el TSC contra el PIT canal 2
   con IF=0 (`clock::init`) y publica `timer::monotonic_nanos`/
   `monotonic_duration`; si la calibración falla, el fallback nominal de
   100 Hz mantiene el contrato. `arch::init_clock()` permite recalibrar de
   forma idempotente.
5. `mem`: allocator físico y direct map.
6. `irq`: controlador de interrupciones.
7. `task`: scheduler (en kernel).
8. `kma::run`: tras CR3 y parking de APs, carga el fixture KMA-M0, aplica
   relocaciones locales, ejecuta `init`/`exit` con W^X y libera la ventana.
   Un fallo se registra y no bloquea el arranque.

## 2. Seguridad

- W^X decidido por `policy::WriteExecutePolicy`: `PageFlags::is_wx()` se
  comprueba en `map`, `map_huge`, rangos físicos y `protect_user_range`. El
  default de librería es `Strict` (rechaza todo W+X); `AllowUser` solo lo instala
  `abi-linux/src/linux_entry.rs` (relaja únicamente hojas `USER`) y su capa VMA
  limita el W+X a anónimo privado. La fachada neutral `arch` expone `TaskFrame`,
  `USER_BASE`/`USER_LIMIT` y helpers de frame/timer/TSS para que los servicios
  no importen `arch::x86_64`.
- `SOFTWARE_SHARED` es la única marca que impide liberar un frame de usuario;
  el dueño es el page cache del kernel y el pin se contabiliza fuera de este
  crate. `protect` no debe perder el bit 9.
- NX, WP, SMEP y SMAP se activan por CPUID cuando están disponibles y AC se
  mantiene limpio; los fallos de copia usuario se recuperan vía `user_copy` con
  `DirectMap` supervisor y devuelven `EFAULT`. El ASLR de usuario (PIE,
  intérprete y stack) está implementado en `services/{dynamic,exec,user}`;
  KASLR fuerte y higher-half siguen pendientes y no se anuncian como
  disponibles. `CpuFeatures::detect` lee CPUID.
- `unsafe` auditado por release; Miri en tests de host donde aplique.
- KMA-M1 verifica firma Ed25519, keyring y revocación antes de mapear, pero
  ejecuta el módulo en ring 0: la frontera de confianza es la firma Ed25519.
  El camino one-shot `run` rechaza dependencias, parámetros y módulos con flags
  SMP/`NO_UNLOAD`, y libera siempre la ventana tras `exit`. `KmaManager` (M3)
  soporta dependencias y `NO_UNLOAD`, rechaza `unload` con referencias
  (`Busy`), dependientes (`HasDependents`) o `NO_UNLOAD`, limpia mappings y
  libera tablas/frames tras `exit`, hace rollback de `init`/mapeo fallidos y
  aplica cuotas tipadas. La quiescencia SMP real (épocas por CPU y TLB
  shootdown) sigue diferida a la fase hardware/SMP.
- El framebuffer del firmware solo se toca a través de `fb::FbMem`. Su único
  `unsafe` es `core::slice::from_raw_parts_mut`; `kernel` y `kernel-gfx` no
  deben reconstruir un puntero desde `FramebufferInfo::base`.
- Sin `static mut`; `SpinLock`/per-CPU. El claim de `FbMem` es un `AtomicBool`
  con liberación en `Drop`. `MmioRegion` reclama el rango físico en una tabla
  acotada con `SpinLock`, comprueba límites/alineación antes de cada acceso y
  solo usa volátiles dentro de bloques `unsafe` con `// SAFETY:`.
- `FXSAVE`/`FXRSTOR` solo se habilitan con `CR0.EM`/`TS` limpios y
  `CR4.OSFXSR`; `OSXSAVE` se limpia para que AVX no pierda estado sin guardar.

## 3. Testing

- **252 tests de host en `src/` (+1 ignorado) + 29 tests de arquitectura** en
  `repos/core/tests/architecture.rs`: tipos, flags, page tables con mocks,
  frame allocator, DMA, ventanas MMIO, framebuffer, FPU, locks, tiempo, reloj
  monótono (conversiones de ciclos, saturación, frecuencia, wrap y muestras TSC
  puras), frame de interrupción, syscall entry, address spaces, ownership de
  páginas compartidas, cargador KMA M0-M2, lifecycle/cuotas/telemetría M3 y
  fuzzing determinista de KMA sin ejecutar instrucciones privilegiadas. Los
  tests de arquitectura (25) verifican el grafo sobre los 7 servicios y
  `kernel-services`: `kavrion-abi` en core/fs/net, `kernel-drivers` solo con
  `kernel-core`, prohibición de `kernel-abi`/`abi-linux`/`abi-native` en los 7
  servicios, `abi-linux` solo depende de `kavrion-abi`/`kernel-core`/
  `kernel-services`, la dep `abi-linux` de `kernel` es `optional = true`,
  `default` contiene `abi-native` y no `abi-linux`, la feature `abi-linux`
  activa `dep:abi-linux`, y ausencia de tokens
  `kernel_abi`/`abi_linux`/`abi_native` en fuentes de producción; el guard
  elimina comentarios, `#[cfg(test)]` y archivos de test antes de comprobar
  tokens e imports reales, y cubre los restos extraídos (default `Strict`,
  fachada `arch`, DRM master/auth, net wire/IFF, VFS, sysfs/devfs/uevent, ext4,
  tmpfs, 9P, gfx, firmware, HID, fixtures, FD, direcciones pendientes y device
  numbers). El reparto por
  módulo del corte anterior (orientativo) es: `user_space` 19, `paging` 21,
  `syscall` 18, `fb` 12, `mmio` 8, `kma` 41 y `time`/`clock`/`timer` 11 entre
  los tres. El fuzzing de KMA vive en
  `repos/libs/kma/tests/mutations.rs` y `src/kma/tests/fuzz.rs`.
- Smokes de guest en QEMU/OVMF (`repos/tests`) para `hlt`/`cli`/CR3, timer,
  preempción, FPU, señales, `mmap` file-backed con pins compartidos, job
  control, PTY y KMA-M0 (`kma-smoke.py`). Este repo no ejecuta QEMU.
- Fuzzing determinista de host: KMA (`src/kma/tests/fuzz.rs`,
  `repos/libs/kma/tests/mutations.rs`), parsers ELF/cpio/PE/texto/terminal en
  `repos/libs/tests/parser_fuzz.rs` y DHCP en `repos/net/tests/dhcp_fuzz.rs`.
  El fuzzing de page tables/`FrameAllocator`, con cobertura y
  KASAN-like/fault injection siguen pendientes; LTP/syzkaller/cargo-fuzz no
  están instalados.

## 4. Próximos pasos

1. Cuotas y límites por proceso para frames y pins de page cache; la
   liberación de address spaces y de los frames clonados ya existe en
   `user_space::destroy_user_space` y el reaping la usa.
2. Dividir `paging.rs` y `arch/x86_64/syscall.rs` por responsabilidad antes de
   añadir más código (superan el límite duro de 800 líneas).
3. Higher-half y KASLR fuerte (ASLR de usuario ya implementado; NX/WP/SMEP/SMAP
   y detección CPUID activos).
4. Per-CPU y SMP: sustituir el estado global de syscall/APIC por área por CPU,
   añadir IPIs y TLB shootdown.
5. KMA-M3: `KmaManager` ya está integrado en `repos/services/src/kma.rs`
   (reexportado por `kernel`); falta
   exponer `KmaStats`/`write_log` por `/proc` o sysfs, añadir quiescencia SMP
   real con épocas/TLB shootdown y validar carga/descarga en hardware; el
   fuzzing con cobertura queda para CI.
6. IOAPIC/MSI, calibración del tick LAPIC para scheduling/deadlines y
   prioridades de preempción; el reloj monótono ya usa TSC calibrado con PIT
   (`clock.rs`) y `kernel` ya consume `arch::monotonic_*` en relojes, timerfd,
   `sysinfo`, `/proc/uptime` y timestamps internos.
7. XSAVE/AVX cuando el soporte de FPU por tarea se amplíe.
8. Invalidación/unmap atómico de pins para que tmpfs pueda compartir páginas;
   hoy solo los inodos inmutables son `cache_sharable`.
9. Construir la consola F4.0 sobre `fb::FbMem` (cursor, scroll, fuentes y
   salida de logs) y eliminar el patrón de escritura directa de
   `repos/kernel/src/init.rs`.
