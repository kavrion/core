# Reglas

Detalle canónico: [`estructura.md`](estructura.md) §7 y
[`tecnica/04-inicializacion-seguridad-testing.md`](tecnica/04-inicializacion-seguridad-testing.md).

- `unsafe` solo aquí, con `// SAFETY:` y API segura alrededor.
- Sin `static mut`; estado per-CPU o con locks.
- Sin `unwrap`/`expect` en rutas de kernel.
- No depende de servicios (`fs`, `net`, `drivers`); solo de `kavrion-abi`
  (`repos/abi`), `kernel-boot`, y la librería pura del workspace
  `repos/libs/kma`. No depende de `kernel-abi`, `abi-linux` ni `abi-native`.
- Los errores del TCB son neutrales (`KernelError`/`KernelResult`, alias de
  `KvError`/`KvResult`); no hay mapeo a `errno` Linux en este crate.
- El framebuffer solo se accede con `fb::FbMem`; ningún otro crate debe
  reconstruir un puntero desde `FramebufferInfo::base`.
- Los tests de host compilan el crate con `std` pero sin ejecutar instrucciones
  privilegiadas (`hlt`, `cli`, `lgdt`, `lidt`) fuera de `not(test)`.
