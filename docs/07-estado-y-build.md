# Estado y build

Detalle canónico: [`README.md`](README.md) (portal y estado resumido) y
[`tecnica/04-inicializacion-seguridad-testing.md`](tecnica/04-inicializacion-seguridad-testing.md).

## Estado

Refactor ABI Fase 2/3 y extracción de semántica Linux residual (2026-12-29):
`kernel-core` depende de `kavrion-abi` (`repos/abi`) para el contrato neutral y
el error `KvError` (alias `KernelError`/`KernelResult`), sin `errno` Linux; no
depende de `abi-linux`, `abi-native` ni `kernel-services`.
Actualización 2026-12-30: TCB ampliado con `src/user_copy.rs`
(copias usuario fault-tolerant/direct-map, SMAP/AC limpio), `src/phys.rs`
(acceso físico validado) y `src/mmio_mapper.rs` (`unsafe impl MmioMapper`
movido desde services; services instala el hook de frames). Guard de
arquitectura: **29 tests** (grafo/imports, 0 unsafe producción fuera del TCB,
ASLR, hooks `/proc/self/fd`, IOMMU/CFS/VFS/net/sysfs/ELF/DRM/input). ASLR de
usuario implementado en services; KASLR fuerte y higher-half siguen pendientes.
Repositorio: `repos/core`. Los servicios neutrales se movieron a
`repos/services` (`kernel-services`, 773 tests) y el dispatcher Linux,
seccomp, frame de señal, `security_uapi/`, vistas `linux_views/` y runtime
`user_runtime/` a `repos/abi-linux`; `kernel` es native-only por defecto y
activa `abi-linux` con su feature opcional (verificado por
`repos/core/tests/architecture.rs`, 29 tests sobre los 7 servicios y
`kernel-services`). La fachada neutral `arch` expone `TaskFrame`, `USER_BASE`,
`USER_LIMIT` y helpers de frame/timer/TSS sin importar `arch::x86_64` desde los
servicios. La entrada syscall es configurable con `SyscallEntryLayout`/
`RegisterSlot`/`NEUTRAL_FMASK`/`set_entry_layout`; `abi-linux/src/linux_entry.rs`
instala `LINUX_FMASK=0x257fd5`, `LINUX_ENTRY_LAYOUT`, hook int80 y `AllowUser`.
La política W^X es `WriteExecutePolicy::{Strict,AllowUser}` con hooks
`set_write_execute_policy`/`write_execute_allowed`/`check_write_execute`
(default de librería `Strict`; `AllowUser` solo lo instala
`abi-linux/src/linux_entry.rs` y su capa VMA restringe el W+X a anónimo
privado). El puente `int 0x80` de
este crate quedó neutral: `set_int80_hook`/`clear_int80_hook`
(`Int80Hook = fn(&mut InterruptFrame)`) y fallback
`KernelError::NotSupported.as_status()`, sin constantes ni consola Linux.

F0 completo: GDT/TSS/IDT, excepciones, page tables propias, CR3, frame
allocator, LAPIC/timer periódico y entrada nativa `syscall` con retorno por
`iretq` (`int 0x80` como puente neutral con hook). Sobre esa base, F1 y F2 usan ya:
mapping de user pages, entrada a ring 3, clonado/limpieza de la ventana de
usuario, FPU/SSE por tarea, DMA contiguo, port I/O, APIC/timer, FS base y los
helpers de frame. `kernel` consume `clone_user_space`, `clear_user_space`,
`destroy_user_space`, `with_root` y `reset_frame_for_exec` en
`fork`/`execve`/`exit`, y registra los hooks de salida de syscall y de timer;
la tabla de procesos, el scheduler y la política viven allí. F2.1 quedó cerrado
en `kernel` con page cache compartida (pins y `SOFTWARE_SHARED`) y job control
de PTY (`SIGSTOP`/`SIGCONT`, `WUNTRACED`/`WCONTINUED` y `TaskState::Stopped`);
este crate aporta los mecanismos de MMU y el vocabulario de estado.

La liberación de address spaces y de frames clonados ya existe
(`destroy_user_space`); faltan la liberación genérica de frames de DMA/page
cache, higher-half y scheduling SMP por CPU; las APs ya pasan a un idle con
interrupciones, `percpu` registra APIC/estado y `ipi` implementa IPIs fijas,
TLB shootdown con ack y self-tests. Falta runqueue por CPU, XSAVE/AVX,
IOAPIC/interrupt remapping y la división de `paging.rs`/`syscall.rs`. El acceso de bajo nivel
al framebuffer para la futura consola F4.0 queda encapsulado en
`fb::FbMem`; falta construir la consola y migrar el patrón de arranque. F4.1
incorpora `mmio::MmioRegion` para registros de dispositivo: valida y reclama el
rango físico, expone acceso volátil seguro y deja el mapeo real detrás de
`MmioMapper`, que `kernel` debe implementar con `PageTableBuilder`; no hay unmap
automático, IOMMU ni cambios de caché posteriores al mapeo.

KMA: `src/kma/loader.rs` conserva `kma::run` (ventana propia en el slot PML4
288, relocaciones, W^X, `init`/`exit` y liberación); `repos/services/src/kma.rs`
(reexportado por `kernel`) usa `KmaManager` en el arranque con los fixtures demo
e imports. M1 verifica firmas
Ed25519 con `KmaKeyring` (`DEFAULT_KEYRING`
con la clave de desarrollo), revocación por `(key_id, build_id)` y digest
canónico de `kma`; un fixture manipulado se rechaza con `BadSignature`. M2
añade exports del kernel (`kma_add`, `kma_kernel_magic`), imports versionados
por FNV-1a y `KmaRegistry` con dependencias/orden/ciclos/refcount. M3 añade
`KmaManager` en `src/kma/manager.rs`: slots independientes de 1 GiB, descarga
con quiescencia, rechazo por referencias (`Busy`), dependientes o
`NO_UNLOAD`, teardown de page tables/frames con `detach_slot`, rollback de
`init`/mapeo fallidos, handles con generación `u64`, cuotas tipadas
(`KmaQuotas`/`KmaQuotaError`), instrumentación (`KmaStats`, `KmaEventLog`,
`write_log`) y tests de fuzzing determinista de host. `KmaManager` ya está
cableado en `repos/services/src/kma.rs`; la quiescencia real por CPU/TLB
shootdown y la validación en hardware/SMP quedan pendientes. Contratos en
[`tecnica/05-kma-m0.md`](tecnica/05-kma-m0.md) y
[`tecnica/06-kma-m3.md`](tecnica/06-kma-m3.md).

MSI/MSI-X: `arch/x86_64/msi.rs` reserva los vectores `0x50..0x60`, usa un stub
con `fxsave`, lee el ISR del LAPIC y despacha el handler registrado. IPIs
`0xF0`/`0xF1` comparten stub y despacho.

Tests de host: **252 en `src/` + 29 de arquitectura** en
`repos/core/tests/architecture.rs` (41 de KMA-M0/M1/M2/M3, 13 de `smp`, 8 de
`mmio`, `percpu`/IPI, MSI, conversiones/calibración del reloj monótono y el
ratchet de grafo/frontera ABI y restos neutralizados). El guard escanea también
`kernel-services`, elimina comentarios/`#[cfg(test)]`/archivos de test antes de
comprobar tokens, valida imports reales y cubre default `Strict`, policy y
fachada `arch`, y los restos de DRM/master/auth, net wire, VFS, sysfs/devfs,
ext4, tmpfs, 9P, gfx, firmware, HID, fixtures, FD, direcciones pendientes y
device numbers. Los smokes de QEMU/OVMF viven en `repos/tests`.

## Build

```bash
cargo test -p kernel-core
```
