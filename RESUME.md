# RESUME.md — Estado del proyecto Luanti→Rust

Actualizado: 2026-12-21 (tarde): Fase 17 INTEGRADA en el runtime/Android en
`wip/fase-17-integracion` (fluidos, partículas vinculadas, worldgen por
mods, engine hooks, materiales y post-proceso validado con naga); ramas
`wip/fase-11-shaders` y `wip/fase-12-pulido` mergeadas en ella. Pendiente:
CI de la rama, merge a `master` y release del APK final. Detalle honesto de
qué quedó cableado y qué subsets quedan en NOTES.md.

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA
> EN EL TELÉFONO.** Ni `cargo` (`check`, `clippy`, `fmt`, `build`, `test`,
> `run`, `bench`, `doc`, `ndk`), ni Gradle, NDK, emulador ni binarios del
> proyecto en el dispositivo. El teléfono solo se usa para editar archivos,
> git/API y leer logs. **Toda** verificación corre EXCLUSIVAMENTE en la nube
> (GitHub Actions).

---

## ESTADO ACTUAL — FASES 1→17 CERRADAS, APK FINAL PUBLICADO

- **Fases 1→17 completas.** `master` contiene el código de la Fase 17
  (`4f593efd2`: base de código `1fcc56eaf` + cierre de docs/release) más el
  commit de puesta al día documental.
- **CI verde 6/6 jobs**:
  - run `50896137187` sobre `1fcc56eaf` (código Fase 17): fmt + clippy
    (`-D warnings`) + build + **1160 tests OK, 0 fallos, 1 ignorado**,
    android check, APK debug, **Gate 2 emulador** (primer frame renderizado,
    logcat limpio), benchmarks y APK final release.
  - run `50897948987` sobre `4f593efd2` (`master`, docs + release): 6/6
    success.
  - El push de este cierre documental dispara un run nuevo en `master`
    (solo docs/comentarios; debe salir verde igual).
- **Release pública `apk-2026-12-21-final`**:
  https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-final
  - Asset instalable: `app-debug.apk` — arm64-v8a, `libmain.so` Deflated,
    firmado con clave debug (mismo formato que a3/a4), **7.178.051 bytes**,
    **md5 `65ada142959021802eea7b0bd327da62`**.
  - Artefacto CI `luanti-android-release` (no adjunto): `app-release-unsigned.apk`
    — release con LTO/codegen-units=1/strip/panic=abort, sin firmar,
    6.214.144 bytes, md5 `1315c846cc0eb2d82266daf31708c296`.
- **Contenido de la Fase 17**: `lfluids` (agua/lava/magma, flujo, source vs
  flowing, daño por contacto, obsidiana), `lparticles_linked` (partículas
  ancladas a nodos/entidades), `lworldgen_mods` (biomas, decoraciones,
  árboles, minerales, estructuras desde mods), `lengine_hooks`
  (physics_step, render_frame, chunk_generated, node_changed, world_tick,
  entity_damage, day_night), materiales translúcidos/emisivos en `ltextures`
  y efectos curados/post-proceso/WGSL crudo con consentimiento en `lshader`.
  Son crates de lógica pura + tests, aislados del runtime (como otras fases).
- **No hay fase en curso.** Lo siguiente es contenido y juegos por defecto
  mediante mods (Adenda 4).

---

## RAMAS Y TRABAJO PENDIENTE

- `master`: estado actual. `fix/fase-17-ci` apunta al mismo commit.
- `wip/fase-11-shaders` y `wip/fase-12-pulido`: **sin mergear a `master`**.
  Contienen el post-proceso GPU en `lrender`/`landroid` y puente
  `mod_store`/`secure_login`, y la dead zone del joystick. Los crates
  `lshader`, `lpkg` y `lsecure` sí están en `master` desde A3. Decidir si se
  retoman/integran o se descartan.
- `wip/fase-13` → `wip/fase-17`: mergeadas en `master`.
- Crates nuevos de la Fase 17 (`lfluids`, `lparticles_linked`,
  `lworldgen_mods`, `lengine_hooks`): cablearlos a `lserver`/`landroid`
  cuando se aborde el contenido/juego por defecto.
- No publicar `app-release-unsigned.apk` como asset instalable: requiere
  firma. El APK público instalable es `app-debug.apk`.

---

## DOCUMENTACIÓN

- Documentos raíz al día: `README.md`, `PLAN_ORDENADO.md`, `NOTES.md`,
  `RESUME.md`, `AGENTS.md`, `SECURITY.md`.
- Frontend Android: `crates/landroid/README.md` y rustdoc de `landroid`.
- Configuración de ejemplo: `luanti.example.toml` (en paralelo con
  `lsettings::default_toml()`).
- `doc/`: documentación original de Luanti conservada como referencia de
  diseño (no se modifica; el estado del fork está en los documentos raíz).

---

## VERIFICACIÓN

- **ORDEN DEL PROPIETARIO (2026-12-21): PROHIBIDO compilar o ejecutar nada en
  el teléfono.** Nada de `cargo` (`check`, `clippy`, `fmt`, `build`, `test`,
  `run`, `bench`, `ndk`), ni Gradle/NDK/emulador, ni ningún binario del
  proyecto en el dispositivo. El teléfono solo se usa para editar archivos,
  git/API y leer logs.
- **Toda** la verificación (fmt, clippy, build, tests, android check, APK,
  Gate 2 emulador, benchmarks y APK final) corre EXCLUSIVAMENTE en la nube:
  GitHub Actions (`.github/workflows/ci.yml`, 6 jobs).
- No tocar los cambios sin commitear de `~/luanti-work` (otro agente).

---

## HITOS RECIENTES

- **2026-12-20**: olas A3 y A4 (capa visual 2), releases `a2c`, `a3`, `a4`.
- **2026-12-21**: fases 13→17 (metadatos/clima, ítems/herramientas, audio,
  rendimiento/`api_version`/tests de contrato/LRS1, fluidos/partículas
  vinculadas/worldgen por mod/engine hooks), arreglo integral del CI,
  merge a `master` y release `apk-2026-12-21-final`. Detalle completo en
  `NOTES.md`.
