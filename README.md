# Luanti — motor en Rust

Repositorio fork de [Luanti](https://github.com/luanti-org/luanti) con el
motor reescrito en Rust.

[![CI](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml/badge.svg)](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml)

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA
> EN EL TELÉFONO.** Nada de `cargo` (`check`, `clippy`, `fmt`, `build`,
> `test`, `run`, `bench`, `doc`, `ndk`), Gradle, NDK, emulador ni binarios
> del proyecto en el dispositivo. El teléfono solo se usa para editar
> archivos, git/API y leer logs. **Toda** verificación y compilación corre
> EXCLUSIVAMENTE en la nube (GitHub Actions). Los comandos de compilación o
> ejecución que aparecen en este README son para CI o equipos de desarrollo,
> **nunca para el teléfono**.

> **Estado: fases 1→17 completas (motor base cerrado).** El motor C++ original
> fue eliminado de la raíz (ver [`NOTES.md`](NOTES.md)); el código original vive
> upstream y en el historial de este fork. El workspace tiene 30 crates en
> Rust: mapa de voxels, red, servidor dedicado asíncrono con generación y
> streaming paralelos, cliente headless, renderizador GPU wgpu 31, física de
> vóxeles, persistencia LRS1, sistema de mods sandboxed (Luau + WASM, 19
> capacidades con consentimiento para las peligrosas), ítems, fluidos,
> partículas, audio, shaders opt-in, tienda y login seguro, frontend Android
> jugable (modo solo con mods) y benchmarks.
>
> **Fase 17 integrada en el runtime (2026-12-21, tarde):** los crates de la
> Fase 17 ya no son lógica aislada — `lfluids` (flujo real de agua/lava/
> magma con daño por contacto), `lparticles_linked` (partículas ancladas a
> nodos/entidades dibujadas en el HUD), `lworldgen_mods` (decoraciones/
> árboles declarados en `[worldgen]` de `mod.toml`, aplicados al generar),
> `lengine_hooks` (hooks tipados disparados en puntos reales del runtime) y
> `lshader` (post-proceso validado con naga antes de tocar la GPU) están
> cableados en `landroid`; los materiales de `ltextures` pintan el color base
> del contenido homónimo. Subsets honestos y tienda/login sin flujo
> interactivo: ver [`NOTES.md`](NOTES.md).
>
> Último APK publicado: **`apk-2026-12-21-fase17-integrada`** (Fase 17
> integrada al runtime/Android; ver
> [Releases](https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-fase17-integrada);
> el anterior, sin integrar al runtime, es `apk-2026-12-21-final`).
>
> La Fase 17 añade cuatro crates de lógica pura con tests (`lfluids`,
> `lparticles_linked`, `lworldgen_mods`, `lengine_hooks`) y completa
> materiales/post-proceso en `ltextures`/`lshader`; como en otras fases, esos
> crates quedan aislados del runtime hasta que se cableen al contenido/juego.

## Documentación

| Documento | Contenido |
|---|---|
| [`PLAN_ORDENADO.md`](PLAN_ORDENADO.md) | Plan y estado de las fases 1→17 (todas completas). |
| [`NOTES.md`](NOTES.md) | Bitácora cronológica de decisiones, cambios y cierres de cada fase. |
| [`RESUME.md`](RESUME.md) | Resumen operativo del estado actual (rama, CI, release, pendientes). |
| [`AGENTS.md`](AGENTS.md) | Contrato de trabajo y filtros de calidad para agentes. |
| [`SECURITY.md`](SECURITY.md) | Política de seguridad del fork y reporte privado de vulnerabilidades. |
| [`crates/landroid/README.md`](crates/landroid/README.md) | Detalle del frontend Android, controles, diagnóstico y compilación del APK. |
| `doc/` | Documentación original de Luanti conservada como referencia de diseño (p. ej. `doc/protocol.txt`). |

## Estructura (crates)

| Crate | Rol |
|---|---|
| [`crates/lcore`](crates/lcore) | Tipos fundamentales: coordenadas (V3S/V3F), `NodeId`, errores y `API_VERSION`. |
| [`crates/lmap`](crates/lmap) | Mapa de voxels: `MapBlock` 16³, registro de contenidos, metadatos de nodo, node timers. |
| [`crates/lnet`](crates/lnet) | Protocolo de red: framing `u16` BE + bincode y mensajes del handshake. |
| [`crates/lworldgen`](crates/lworldgen) | Generación de mundo procedural determinista (noise, rayon). |
| [`crates/llight`](crates/llight) | Iluminación solar y propagación en `param1` (paralela con rayon) + día/noche. |
| [`crates/lmesh`](crates/lmesh) | Mallado de chunks con culling de caras y oclusión ambiental por vértice. |
| [`crates/lrender`](crates/lrender) | Renderizador GPU (wgpu 31): cámara, pipelines, chunks y overlay 2D. |
| [`crates/lphys`](crates/lphys) | Física de vóxeles determinista: gravedad, colisión AABB, fricción, salto y daño por caída. |
| [`crates/lpersist`](crates/lpersist) | Persistencia del mapa por bloque (`LRS1` + bulk) con backup y rollback. |
| [`crates/lsettings`](crates/lsettings) | Configuración TOML tipada (`luanti.toml`); toda funcionalidad nueva es opt-in. |
| [`crates/lserver`](crates/lserver) | Servidor dedicado tokio: TCP, streaming, timers, mods, entidades, inventario/crafteo, clima y metadatos. |
| [`crates/lclient`](crates/lclient) | Cliente headless: handshake completo, mundo local y edición de nodos. |
| [`crates/lmods`](crates/lmods) | API de mods sandboxed: Luau + WASM (fuel/memoria), capacidades, comandos/consultas/eventos y estado visual. |
| [`crates/lauth`](crates/lauth) | Autenticación de jugadores: hash salteado sha256+salt, tokens de sesión y privilegios. |
| [`crates/litems`](crates/litems) | Ítems, herramientas, armaduras, comida, combustible, líquidos y drops. |
| [`crates/lfluids`](crates/lfluids) | Fluidos con flujo real: agua, lava y magma (propagación, source/flowing, daño, obsidiana). |
| [`crates/laudio`](crates/laudio) | Motor de audio lógico: sonidos 2D/3D, música, ambiente y atenuación por distancia. |
| [`crates/lparticles`](crates/lparticles) | Emisores y packs de partículas de la capa visual 2. |
| [`crates/lparticles_linked`](crates/lparticles_linked) | Partículas ancladas a nodos y entidades (humo, fuego, burbujas, chispas, polvo, magia). |
| [`crates/lworldgen_mods`](crates/lworldgen_mods) | Generación de mundo por mod: biomas, decoraciones, árboles, minerales y estructuras. |
| [`crates/lengine_hooks`](crates/lengine_hooks) | Engine hooks profundos: física, render, chunk generado, cambio de nodo, tick, daño, día/noche. |
| [`crates/ltextures`](crates/ltextures) | Texturas, packs y materiales (alfa/transparencia, emisivo, animado). |
| [`crates/lmodels`](crates/lmodels) | Modelos 3D, huesos y animaciones. |
| [`crates/lcamera`](crates/lcamera) | Cámaras 1ª/3ª persona, libre y cinemáticas con secuencias y keyframes. |
| [`crates/luiform`](crates/luiform) | UI avanzada y formspecs. |
| [`crates/lshader`](crates/lshader) | Capa 3 de shaders opt-in: efectos curados, DSL sandboxed y WGSL crudo con consentimiento. |
| [`crates/lsecure`](crates/lsecure) | SRP-6a (RFC 5054) cliente/servidor + TLS real (rustls+ring). |
| [`crates/lpkg`](crates/lpkg) | Tienda/descargador de mods: catálogo versionado, HTTPS, instalación segura y política de capacidades. |
| [`crates/lbenches`](crates/lbenches) | Benchmarks de rendimiento (criterio de no regresión en CI). |
| [`crates/landroid`](crates/landroid) | Frontend Android jugable: GameActivity + winit 0.30 + wgpu 31, modo solo con mods Luau, HUD táctil, física y APK arm64. |

## Compilar y probar

Requiere Rust estable. **ORDEN DEL PROPIETARIO: no se compila ni se ejecuta
nada en el teléfono** — ni `cargo check`, `clippy`, `fmt`, `build`, `test`,
`run`, ni Gradle/NDK/emulador. Toda la verificación corre exclusivamente en
GitHub Actions; el teléfono solo se usa para editar archivos y git/API. Los
comandos que ejecuta el CI (`.github/workflows/ci.yml`) en cada push son:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace --no-fail-fast
```

Además corre `android check` (target `aarch64-linux-android`), APK debug,
**Gate 2** (smoke del APK en emulador Android con captura y logcat limpio),
benchmarks y APK final release con md5. Ver [`AGENTS.md`](AGENTS.md) §3.

### Ejecutar el servidor dedicado

> Solo en un equipo/entorno de desarrollo o en la nube; **no en el teléfono**
> (ver la orden del propietario arriba).

```sh
cargo run -p lserver
```

Escucha en `127.0.0.1:30000` (puerto de Luanti) por defecto. Los logs se
controlan con `RUST_LOG`, p. ej. `RUST_LOG=info cargo run -p lserver`.
Ctrl-C apaga el servidor de forma graciosa.

### Mods

Los mods viven en `mods/<nombre>/`: un `mod.toml` (manifiesto con
capacidades) y scripts Luau (`.luau`) o WASM (`.wasm`). El servidor los carga
al arrancar (`[mods] dir` en `luanti.toml`, por defecto `mods/`) y los **recarga en
caliente** al cambiar sus archivos. Los scripts solo dan órdenes
(`host.command`/`host.query`); Rust las valida contra las 19 capacidades
declaradas y las ejecuta — los mods no acceden a disco, red ni GPU. Las 4
capacidades peligrosas (`engine_hooks`, `raw_shaders`, `texture_packs`,
`models`) exigen consentimiento explícito del servidor
(`[mods] dangerous_capabilities = true`). Ver `mods/example/` y la sección
`lmods` de [`NOTES.md`](NOTES.md).

### Configuración

El servidor lee `luanti.toml` al arrancar (archivo ausente o malformado →
defaults; el arranque nunca falla). Copia `luanti.example.toml` y ajusta:
**toda funcionalidad nueva viene apagada por defecto** (política del
proyecto — ver `lsettings` en [`NOTES.md`](NOTES.md)): iluminación completa,
chat por cable, persistencia del mapa, login, día/noche y capacidades
peligrosas de mods son opt-in. El archivo de ejemplo generado por
`lsettings::default_toml()` es la fuente única de los defaults.

## App Android (APK)

El frontend Android (`crates/landroid`) arranca en **modo solo**: mundo
local instantáneo con mods Luau, física del jugador (`lphys`), HUD táctil
(joystick + ROMPER/PONER), día/noche, mods Luau con hot reload, y
partículas/formularios/cámaras de mods. Compilación **solo en CI o en un
equipo de desarrollo — nunca en el teléfono** (JDK 17, NDK r29, `cargo-ndk`):

```sh
cd crates/landroid
cargo ndk -t arm64-v8a --platform 26 \
    -o android/app/src/main/jniLibs/ \
    build --release --manifest-path ../../Cargo.toml -p landroid
cd android && ./gradlew assembleDebug
# → android/app/build/outputs/apk/debug/app-debug.apk
```

Release pública actual:
[`apk-2026-12-21-fase17-integrada`](https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-fase17-integrada)
— asset instalable `app-debug.apk` (arm64-v8a, firmado con clave debug),
7.440.415 bytes, md5 `0f905e088a8955660079d234c2ba00ec`, sha256
`549a74f58ff8feb39316a9f520f339fb593b0e5016e1543191935ded2865f370`.
Release anterior (Fase 17 sin integrar al runtime):
[`apk-2026-12-21-final`](https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-final),
7.178.051 bytes, md5 `65ada142959021802eea7b0bd327da62`.
El artefacto `luanti-android-release` del CI produce además
`app-release-unsigned.apk` (release con LTO/codegen-units=1/strip/panic=abort,
sin firmar). Ver [`crates/landroid/README.md`](crates/landroid/README.md).

## Contribuir

Lee [`PLAN_ORDENADO.md`](PLAN_ORDENADO.md) (plan y reglas por fase),
[`NOTES.md`](NOTES.md) (bitácora y decisiones de la migración) y
[`AGENTS.md`](AGENTS.md) (contrato de trabajo y filtros de calidad).

## Licencia

LGPL-2.1-or-later, heredada del proyecto original. Ver `LICENSE.txt` y
`COPYING.LESSER`.
