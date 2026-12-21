# PLAN ORDENADO — Luanti→Rust (una sola numeración)

> Lista unificada y en orden. Los nombres viejos van entre paréntesis para
> comparar con los documentos del repo.
> Última actualización: 2026-12-21 (Fase 16 código publicado en master; Fase 17 en curso).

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
| 11 | Conectar shaders, tienda y login seguro | Shaders capa 3, tienda `lpkg`, login `lsecure` SRP-6a+TLS. Push a `wip/fase-11-shaders`. |
| 12 | Pulido final | Dead zone del joystick (evitar tembleque en reposo), feedback de botones HUD, paleta de colores por bloque. Push a `wip/fase-12-pulido`. |
| 13 | Mundo completo para mods | Metadatos de nodo (SetNodeMetadata/RemoveNodeMetadata/GetNodeMetadata, evento NodeMetadataChange, capacidad NodeMetadata), clima (SetWeather/GetWeather, evento WeatherChange), campo weather en Inner. Push a `wip/fase-13-mundo-mods`. |
| 14 | Ítems, herramientas y máquinas | Registro de ítems (item_defs con nombre, stack_max, grupo, herramienta, comida, combustible), herramientas con daño y durabilidad, armaduras, comida, recetas, hornos, máquinas, líquidos y drops (ola A5). Push a `wip/fase-14-items-herramientas-maquinas`. |
| 15 | Audio | Crate `laudio` con `SoundDef`, `SoundType`, `SoundRegistry`, `SoundInstance`, `AudioEngine`. Sonidos 2D/3D, música de fondo (una pista a la vez), ambiente con bucle, atenuación 3D por distancia desde el oyente, limpieza de instancias terminadas. Push a `wip/fase-15-audio`. |
| 16 | Rendimiento, API version y evolución segura | Optimización máxima (LTO, codegen-units=1, strip, panic=abort). `api_version` negociada en handshake. Tests de contrato con mods. Migraciones/backups del guardado (LRS1) y rollback. Benchmarks en CI. Código pusheado a `wip/fase-16-rendimiento-apk-final` y mergeado a `master`. |
| 17 | Fluidos, partículas vinculadas y generación por mod (rama `wip/fase-17-fluidos-particulas-generacion`) | **Fluidos con flujo real**: agua, lava, magma con propagación, source vs flowing, daño por contacto. **Partículas vinculadas**: emisores anclados a entidades y nodos (humo sobre fogata, burbujas bajo agua, chispas al cavar). **Generación de mundo por mod**: registro de biomas, cuevas, árboles desde mods. **Engine hooks profundos**: on_step de física, on_frame de render, on_chunk_generated. **Materiales y post-proceso por mod**: texturas translúcidas, reflectantes, emisivas, WGSL crudo con consentimiento. |

---

## AHORA MISMO ESTAMOS AQUÍ

## AHORA MISMO ESTAMOS AQUÍ

| # | Fase | Qué falta |
|---|---|---|
| 17 | Fluidos, partículas vinculadas y generación por mod (rama `wip/fase-17-fluidos-particulas-generacion`) | **Fluidos con flujo real**: agua, lava, magma con propagación, source vs flowing, daño por contacto. **Partículas vinculadas**: emisores anclados a entidades y nodos. **Generación de mundo por mod**: registro de biomas, cuevas, árboles desde mods. **Engine hooks profundos**: on_step, on_frame, on_chunk_generated. **Materiales y post-proceso por mod**: texturas translúcidas, reflectantes, emisivas, WGSL crudo con consentimiento. |

---

## En una sola frase

**1 → 16 ya están hechas (código en master) · ahora vamos por la 17 (fluidos con flujo real, partículas vinculadas, generación de mundo por mod, engine hooks profundos, materiales y post-proceso por mod) · al final de la 17 sale el APK final.**

---

## Regla de trabajo por cada fase

1. Rama `wip/<nombre>` desde `origin/master` (nunca trabajar en `master` directamente).
2. Código + tests.
3. `cargo fmt --all --check`, clippy y tests (lo pesado corre en CI).
4. Push a la rama `wip/...`.
5. CI verde: fmt + clippy + build + test + Android + APK + Gate 2 (emulador).
6. Gate 1 vs APK oficial.
7. Merge a `master` con árbol idéntico.
8. Release público con APK + md5.
9. Actualizar `NOTES.md` y `RESUME.md`.
10. Recién entonces, siguiente fase.
