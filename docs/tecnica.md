# kernel-core — documentación técnica

Interfaces, contratos y límites del TCB. El detalle está dividido por dominio;
este archivo solo indexa y no repite firmas ni tablas de bits.

## Documentos

| Archivo | Contenido | Cuándo usarlo |
|---|---|---|
| [`tecnica/01-frontera-y-modulos.md`](tecnica/01-frontera-y-modulos.md) | Propósito, frontera de confianza (TCB frente a safe Rust) y mapa de módulos por grupo. | Para entender qué entra en el TCB y qué documento explica cada módulo. |
| [`tecnica/02-paging-frames-dma.md`](tecnica/02-paging-frames-dma.md) | `mem` (`PageFlags`), `paging` (PTE, page tables, `SOFTWARE_SHARED`), `user_space`, `frame`, `dma`, `fb` (ventana del framebuffer) y `mmio` (ventanas de registros y `MmioMapper`). | Para tocar MMU, page tables, address spaces, memoria física contigua, buffers DMA, MMIO o el acceso al framebuffer. |
| [`tecnica/03-cpu-irq-fpu-syscall.md`](tecnica/03-cpu-irq-fpu-syscall.md) | Port I/O, LAPIC/ring 3, reloj monótono TSC (`clock`), FPU, `sync`, IRQ, CPU, task/time, PE/console/error, excepciones y entrada `syscall`/`int 0x80`. | Para revisar entrada/salida de CPU, interrupciones, reloj monótono, cambio de contexto, FPU o syscalls. |
| [`tecnica/04-inicializacion-seguridad-testing.md`](tecnica/04-inicializacion-seguridad-testing.md) | Orden de inicialización, invariantes de seguridad, suite de host y próximos pasos. | Para arrancar el TCB, revisar W^X/`unsafe` o planificar deuda y límites. |
| [`tecnica/05-kma-m0.md`](tecnica/05-kma-m0.md) | Cargador KMA-M0 one-shot: contrato `kma_module`, ventana PML4 288, relocaciones, W^X, fixture, errores y límites. | Para cargar/ejecutar el módulo demo o revisar su seguridad. |
| [`tecnica/06-kma-m3.md`](tecnica/06-kma-m3.md) | KMA-M3: `KmaManager`, ciclo de vida load/unload, slots, teardown, rollback, cuotas, stats/eventos/logs, fuzzing de host y límites SMP/hardware. | Para usar la API persistente M3 o entender qué queda diferido a SMP/hardware. |

## Regla de lectura

- `docs/README.md` es el portal: orienta, enlaza tareas y resume el estado.
- `tecnica.md` (este archivo) es el índice: elige el dominio y no duplica el
  diseño.
- `tecnica/NN-*.md` es el detalle: conserva firmas, tablas, contratos y
  limitaciones.
- `estructura.md` describe el árbol de `src/`, la responsabilidad por archivo y
  dónde añadir código.

## Contrato neutral y errores

`kernel-core` (`repos/core`) depende de `kavrion-abi` (`repos/abi`) y
`kernel-boot`; no depende de `abi-linux` ni `abi-native`. Su error neutral es
`KvError`/`KvResult` de `kavrion-abi`, reexportado como
`KernelError`/`KernelResult` en `src/error.rs`, con estados propios KNA-1 y sin
`errno` Linux. La traducción a `-errno` vive exclusivamente en la capa opcional
`abi-linux`. La fachada neutral `arch` (`TaskFrame`, `USER_BASE`/`USER_LIMIT`,
helpers de frame/timer/TSS) evita que los servicios importen
`arch::x86_64`. Los 29 tests de `repos/core/tests/architecture.rs` fijan el
grafo sobre los 7 servicios y `kernel-services`, comprueban que `abi-linux`
solo depende hacia dentro (`kavrion-abi`, `kernel-core`, `kernel-services`), que
la dependencia `abi-linux` de `kernel` es `optional = true`, que `default`
contiene `abi-native` y no `abi-linux`, que la feature `abi-linux` activa
`dep:abi-linux`, prohíben los tokens `kernel_abi`/`abi_linux`/`abi_native` en
las fuentes de producción de los servicios (eliminando comentarios,
`#[cfg(test)]` y archivos de test antes de comprobar) y verifican los restos
extraídos de la neutralización (default `Strict`, DRM/master/auth, net wire/IFF,
VFS, sysfs/devfs/uevent, ext4, tmpfs, 9P, gfx, firmware, HID, fixtures, FD,
direcciones pendientes y device numbers).

## Convenciones

- Documentación en español; identificadores y comentarios técnicos en inglés.
- Los enlaces a código son relativos al repo (`../src/...`).
- Las referencias a módulos usan el nombre del archivo o del submódulo, no rutas
  absolutas.
- El framebuffer del firmware solo se accede con `fb::FbMem`; el único `unsafe`
  asociado es el `from_raw_parts_mut` del módulo.
- Si cambia `InterruptFrame`, `FpuState`, `Tss`, `PageFlags` o
  `PageTableEntry`, actualiza el documento de dominio, los tests de layout y
  `docs/README.md` en el mismo cambio.
