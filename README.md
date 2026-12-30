# kernel-core

Núcleo de confianza (TCB) de kernel: el crate donde el `unsafe` es estructural,
pequeño y auditable; `kernel` conserva algunos wrappers de init/userland como
deuda documentada con `// SAFETY:`.

Estado: F0 completo; F1 y F2 sobre esa base; F2.1 cerrado en `kernel-services`
con page cache compartida y job control de PTY; KMA-M0..M3 implementados y
`KmaManager` integrado en el arranque; reloj monótono TSC calibrado con PIT
(IF=0). Repositorio `repos/core` (package `kernel-core`), con dependencia
neutral `kavrion-abi` (`repos/abi`) y error `KvError`/`KvResult` (alias
`KernelError`/`KernelResult`), sin `errno` Linux. Incluye `user_copy` (copias usuario direct-map/SMAP estricto), `phys` (acceso físico seguro) y `mmio_mapper` (mapper MMIO de la TCB). 252 tests de host en `src/` +
29 tests de arquitectura en `tests/architecture.rs` (grafo de los 7 servicios
e `kernel-services`, dep opcional `abi-linux` de `kernel`, features default
`abi-native` sin `abi-linux`, imports reales y restos extraídos de la pasada de
neutralización). La fachada neutral `arch` expone `TaskFrame`, `USER_BASE`,
`USER_LIMIT` y helpers de frame/timer/TSS sin filtrar `arch::x86_64` a los
servicios. La entrada `syscall` usa un `SyscallEntryLayout` configurable
(registros y `FMASK`; default neutral KNA-1 `rax`/`rdi,rsi,rdx,r10,r8,r9`/`rax`)
que cada perfil instala; la política W^X (`policy::WriteExecutePolicy`) tiene
default `Strict` y `AllowUser` solo lo instala `abi-linux/src/linux_entry.rs`
(con la restricción de su capa VMA a anónimo privado). El puente `int 0x80` es
neutral: `set_int80_hook`/`clear_int80_hook` (`Int80Hook = fn(&mut
InterruptFrame)`) y fallback `KernelError::NotSupported.as_status()` en el
registro de resultado configurado.

| Página | Contenido |
|---|---|
| [docs/01-proposito.md](docs/01-proposito.md) | Propósito del TCB y deuda documentada. |
| [docs/02-modulos.md](docs/02-modulos.md) | Tabla de módulos y responsabilidad de cada uno. |
| [docs/03-syscalls-y-excepciones.md](docs/03-syscalls-y-excepciones.md) | ABI de syscall, `InterruptFrame`, excepciones, timer y hooks de salida. |
| [docs/04-memoria-y-address-spaces.md](docs/04-memoria-y-address-spaces.md) | Clonado de address spaces, page cache compartida y reutilización del root para exec. |
| [docs/05-framebuffer.md](docs/05-framebuffer.md) | `fb::FbMem` y acceso validado al framebuffer GOP. |
| [docs/06-reglas.md](docs/06-reglas.md) | Reglas de `unsafe`, estado y dependencias. |
| [docs/07-estado-y-build.md](docs/07-estado-y-build.md) | Estado por fases y comando de test. |
| [docs/08-licencia-y-referencias.md](docs/08-licencia-y-referencias.md) | Documentación relacionada, licencia y workspace. |
| [docs/README.md](docs/README.md) | Portal de documentación, mapa por tareas y estado. |

Licencia: doble GPL-3.0-or-later o comercial Kavrion - X - Xscriptor. Ver `LICENSE`, `LICENSE-GPL-3.0` y `COMMERCIAL.md`.

Workspace: parte del workspace Kavrion; los crates entre repos usan dependencias `path` hermanas (`../abi`, `../boot`, `../core`, ...) y los packages `kernel-*` conservan su nombre.
