# PLAN ORDENADO — Luanti→Rust (una sola numeración)

> Lista unificada y en orden. Los nombres viejos van entre paréntesis para
> comparar con los documentos del repo.
> Última actualización: 2026-12-21 (Fases 1→17 hechas; APK final de la Fase 17 publicado).

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA
> EN EL TELÉFONO.** Ni `cargo` (`check`, `clippy`, `fmt`, `build`, `test`,
> `run`, `bench`, `doc`, `ndk`), ni Gradle, NDK, emulador ni binarios del
> proyecto en el dispositivo. El teléfono solo se usa para editar archivos,
> git/API y leer logs. **Toda** verificación corre EXCLUSIVAMENTE en la nube
> (GitHub Actions). Aplica a cualquier agente o persona que trabaje en el
> proyecto.

---

## LO QUE YA ESTÁ HECHO

| # | Fase | Qué se hizo |
|---|---|---|
| 1 | Motor base en Rust | Mapa de bloques, red y servidor funcionando (se borró el motor viejo en C++). |
| 2 | Generación de mundo | Terreno, bloques y mundo determinista. |
| 3 | Login, luz y velocidad | Inicio de sesión, iluminación, temporizadores y uso de varios núcleos. |
| 4 | Mods + cliente | Sistema de mods en Luau (sandbox) y cliente del juego. |
| 5 | Ajustes, chat y guardado | Configuración, chat, iluminación completa y guardado del mapa. |
| 6 | Gráficos 3D y gameplay | Renderizador wgpu, WASM, día/noche, inventario y crafteo. |
| 7 | App Android | Frontend táctil, HUD visible, colores por bloque y APK funcionando en el teléfono (fases 7a y 7b). |
| 8 | Contenido y mods en Android | Nodos desde mods, biomas, cuevas, árboles, hooks de generación y mods en modo solo (olas A1, A2a, A2b, A2c). |
| 9 | Física, entidades y bases | Física del jugador, entidades, hooks de motor, WASM con límite de memoria y bases de shaders, login seguro y tienda de mods (ola A3). Último APK publicado: `apk-2026-12-20-a3`. |
| 10 | Capa visual 2 | Texturas, modelos 3D con animaciones, partículas, UI/formspecs y cámaras, cableadas al render/UI/cámara en `lserver` y al modo solo Android (ola A4). Merge `4c75d167c`, CI verde + Gate 2 emulador. Último APK publicado: `apk-2026-12-20-a4`. |
| 11 | Conectar shaders, tienda y login seguro | Shaders capa 3, tienda `lpkg`, login `lsecure` SRP-6a+TLS. En su rama `wip/fase-11-shaders` (sin mergear a `master`; los crates `lshader`, `lpkg` y `lsecure` sí están en `master` desde A3). |
| 12 | Pulido final | Dead zone del joystick (evitar tembleque en reposo), feedback de botones HUD, paleta de colores por bloque. En su rama `wip/fase-12-pulido` (sin mergear a `master`; el feedback de botones y la paleta por bloque ya estaban en fases previas). |
| 13 | Mundo completo para mods | Metadatos de nodo (SetNodeMetadata/RemoveNodeMetadata/GetNodeMetadata, evento NodeMetadataChange, capacidad NodeMetadata), clima (SetWeather/GetWeather, evento WeatherChange), campo weather en Inner. Push a `wip/fase-13-mundo-mods`. |
| 14 | Ítems, herramientas y máquinas | Registro de ítems (item_defs con nombre, stack_max, grupo, herramienta, comida, combustible), herramientas con daño y durabilidad, armaduras, comida, recetas, hornos, máquinas, líquidos y drops (ola A5). Push a `wip/fase-14-items-herramientas-maquinas`. |
| 15 | Audio | Crate `laudio` con `SoundDef`, `SoundType`, `SoundRegistry`, `SoundInstance`, `AudioEngine`. Sonidos 2D/3D, música de fondo (una pista a la vez), ambiente con bucle, atenuación 3D por distancia desde el oyente, limpieza de instancias terminadas. Push a `wip/fase-15-audio`. |
| 16 | Rendimiento, API version y evolución segura | Optimización máxima (LTO, codegen-units=1, strip, panic=abort). `api_version` negociada en handshake. Tests de contrato con mods. Migraciones/backups del guardado (LRS1) y rollback. Benchmarks en CI. Código pusheado a `wip/fase-16-rendimiento-apk-final` y mergeado a `master`. |
| 17 | Fluidos, partículas vinculadas y generación por mod | **Fluidos con flujo real** (`lfluids`): agua, lava, magma con propagación, source vs flowing, daño por contacto e interacción agua-lava (obsidiana). **Partículas vinculadas** (`lparticles_linked`): emisores anclados a entidades y nodos (humo, fuego, burbujas, chispas, polvo, magia). **Generación de mundo por mod** (`lworldgen_mods`): registro de biomas, decoraciones, árboles, minerales y estructuras. **Engine hooks profundos** (`lengine_hooks`): physics_step, render_frame, chunk_generated, node_changed, world_tick, entity_damage, day_night. **Materiales y post-proceso por mod**: texturas translúcidas/emisivas (`ltextures`), efectos curados con color grading (`lshader`) y WGSL crudo solo con consentimiento (`raw_shaders`). Los crates nuevos son lógica pura con tests (aislados del runtime, como otras fases). CI verde (run `50896137187`, 6/6 jobs, 1160 tests OK, Gate 2 emulador OK), merge a `master` y release **`apk-2026-12-21-final`**. |

---

## AHORA MISMO ESTAMOS AQUÍ

Fase 17 **integrada en el runtime/Android** en `wip/fase-17-integracion`
(fluidos, partículas vinculadas, worldgen por mods, engine hooks,
materiales y post-proceso validado con naga), con las ramas
`wip/fase-11-shaders` y `wip/fase-12-pulido` ya mergeadas en ella. Pendiente
de la tanda: CI verde en la rama, merge a `master` y release del APK final
con la integración. Lo siguiente después es contenido y juegos por defecto
mediante mods (Adenda 4), sin tocar la ruta crítica del motor.

> **Alcance del cierre original (2026-12-21, superado por la integración):**
> la Fase 17 se cerró como lógica pura + tests sin cablear a
> `lserver`/`landroid`. El propietario pidió luego integrarla en el APK:
> ver NOTES.md «Fase 17 INTEGRADA en el runtime/Android». Subsets honestos:
> el agua generada estática no fluye, los materiales aportan color base
> (sin atlas GPU), y tienda (`lpkg`/`ModStore`) y login (`lsecure`/
> `SecureLogin`) quedan como primitivas compiladas sin flujo interactivo
> (no hay servidor ni UI en modo solo).

---

## En una sola frase

**1 → 17 ya están hechas (código en `master`, CI verde + Gate 2 + APK final publicado) · el siguiente trabajo es contenido/juegos por defecto mediante mods.**

---

## Regla de trabajo por cada fase

1. Rama `wip/<nombre>` desde `origin/master` (nunca trabajar en `master` directamente).
2. Código + tests.
3. **Prohibido compilar/ejecutar en el teléfono**: nada de `cargo` (`check`, `clippy`, `fmt`, `build`, `test`, `run`, `bench`, `doc`, `ndk`) ni Gradle/NDK/emulador ni binarios del proyecto en el dispositivo. `fmt`, clippy, build, tests y APK se validan únicamente en CI (GitHub Actions). El teléfono solo edita archivos, usa git/API y lee logs.
4. Push a la rama `wip/...`.
5. CI verde: fmt + clippy + build + test + Android + APK + Gate 2 (emulador).
6. Gate 1 vs APK oficial.
7. Merge a `master` con árbol idéntico.
8. Release público con APK + md5.
9. Actualizar `NOTES.md` y `RESUME.md`.
10. Recién entonces, siguiente fase.
