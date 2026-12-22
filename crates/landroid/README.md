# landroid — frontend Android jugable del motor Luanti en Rust

> **ORDEN DEL PROPIETARIO (2026-12-21) — PROHIBIDO COMPILAR O EJECUTAR NADA
> EN EL TELÉFONO.** Ni `cargo` (`check`, `clippy`, `fmt`, `build`, `test`,
> `run`, `bench`, `doc`, `ndk`), ni Gradle, NDK, emulador ni binarios del
> proyecto en el dispositivo. El teléfono solo se usa para editar archivos,
> git/API y leer logs. **Toda** verificación y compilación del APK corre
> EXCLUSIVAMENTE en la nube (GitHub Actions) o en un equipo de desarrollo.

Frontend Android del motor (fases 7→17): **modo solo** — mundo local
instantáneo SIN servidor — con **HUD táctil visible** (joystick + botones
ROMPER/PONER), **colores por bloque**, día/noche local, **física del jugador**
(`lphys`: gravedad, colisión y daño por caída), **mods sandboxed en Luau** con
hot reload, **partículas, formularios (formspecs) y cámaras de mods**, edición
local y empaquetado como APK arm64. Al abrirla ya hay mundo: moverse, mirar,
cavar y colocar sin dependencia alguna (el cliente de red `lclient`/`net`
queda en el crate, testeado, para el switch futuro cuando exista infra de
servidor).

- **Stack**: GameActivity (AGDK, `androidx.games:games-activity:4.4.0`) +
  winit 0.30 (feature `android-game-activity`) + wgpu 31 (**GLES primero**,
  Vulkan+GLES de fallback, vía [`lrender`](../lrender)) +
  [`lworldgen`](../lworldgen) (generación del mundo local) +
  [`lmesh`](../lmesh) (mallado) + [`llight`](../llight) (luz solar) +
  [`lphys`](../lphys) (física del jugador y entidades) +
  [`lmods`](../lmods) (Luau sandboxed; **sin** backend WASM en Android) +
  Fase 17 cableada al runtime: [`lfluids`](../lfluids) (flujo de agua/lava/
  magma con daño por contacto), [`lparticles_linked`](../lparticles_linked)
  (partículas ancladas en el HUD), [`lworldgen_mods`](../lworldgen_mods)
  (decoraciones/árboles de `[worldgen]` en `mod.toml`),
  [`lengine_hooks`](../lengine_hooks) (hooks tipados en puntos reales) y
  [`lshader`](../lshader) (post-proceso validado con naga).
- **Paquete Java**: `dev.luanti.landroid` (`MainActivity` es una shell mínima
  de ~60 líneas del ejemplo known-good `rust-mobile/rust-android-examples` →
  `agdk-winit-wgpu`).
- **Release pública actual**: `apk-2026-12-21-fase17-integrada`
  (https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-fase17-integrada)
  — asset `app-debug.apk`, arm64-v8a, firmado debug, 7.440.415 bytes,
  md5 `0f905e088a8955660079d234c2ba00ec`, sha256
  `549a74f58ff8feb39316a9f520f339fb593b0e5016e1543191935ded2865f370`;
  CI de `master` run `50928456452` sobre `5bd5c108b` (6/6 jobs, Gate 2 OK).
  Release anterior (Fase 17 sin integrar al runtime): `apk-2026-12-21-final`.

## Modo solo (el arranque)

En el primer `Resumed` la app genera el mundo local (antes del primer
render): terreno [`lworldgen`](../lworldgen) —el mismo generador
determinista que usa `lserver`— con semilla documentada (`solo::SOLO_SEED`)
y radio `solo::SOLO_RADIUS = 2` chunks (5×5 columnas × 4 niveles Y = 100
chunks, 409 600 nodos). Generación y mallado van en paralelo (rayon); el
mundo se vuelca en la réplica de `world::WorldState`, se aplican los hooks de
generación de mods y se malla completo con adyacencia cruzada entre chunks.

**Qué NO es** (límites documentados, no son bugs):

1. **Sin guardado/carga**: el mundo es efímero por sesión — al cerrar la app
   se pierden los edits (`lpersist` es de `lserver`).
2. **Sin multijugador**: un solo jugador, sin servidor.
3. **Mundo acotado**: editar fuera del mundo cargado se rechaza (no se crean
   bloques flotantes en chunks sin cargar).
4. **Sin input de semilla**: constante `SOLO_SEED` (pantalla de conexión
   diferida).
5. **Sin botón de salto ni vuelo libre** en los controles base: el joystick
   mueve en el plano horizontal y la gravedad/colisión la aplica `lphys`; un
   mod con capacidad `physics` puede sobrescribir la física del jugador
   (`SetPhysics`). El daño por caída se registra en el log (sin HUD de vida).
6. **Sin texturas/modelos 3D en pantalla**: los bloques usan **color plano
   por contenido** (sustituto v1 de texturas). `ltextures`/`lmodels` existen
   como crates, y `VisualState` valida/registra sus comandos, pero el render
   Android sigue pintando color sólido por bloque.
7. **Sin inventario/crafteo/chat visible en modo solo**: los comandos de
   inventario/crafteo, `RegisterItem` y `SetWeather` no tienen efecto en el
   modo solo (subset documentado en `solo_mods.rs`); el chat de mods se
   escribe en el log.
8. **Sin WASM en Android**: `lmods` se compila con `default-features = false`
   (solo Luau) para no arrastrar wasmtime al APK.
9. **Un solo `EventLoop` por proceso**: limitación de winit 0.30; si el OS
   destruye y recrea la Activity, `android_main` se llama dos veces y el
   segundo `EventLoop::build` falla (se loguea y se sale limpiamente).

## Arquitectura

```text
┌────────────────────── hilo del event loop (winit/AGDK) ──────────────────────┐
│  MainActivity (GameActivity) → android_main(app)                             │
│    └─ EventLoop<AppEvent> + ApplicationHandler (app::App)                    │
│         ├─ winit 0.30: ventana + touches                                     │
│         ├─ window_handle::OwnedWindowHandle (ANativeWindow acquire/release   │
│         │   RAII — obligatorio: sin él la app rompe al suspender)            │
│         ├─ wgpu 31 + lrender::Renderer (bootstrap async con pollster en      │
│         │   Resumed; se DROPA en Suspended)                                  │
│         ├─ solo: en el PRIMER Resumed genera el mundo local (lworldgen +     │
│         │   rayon) y lo malla completo antes del primer render               │
│         ├─ solo_mods::SoloMods: lmods (Luau) en el hilo del event loop —     │
│         │   generación/edición/timers/hot reload, entidades y física lphys, │
│         │   estado visual (partículas, formularios, cámaras)                 │
│         ├─ controls::TouchControls (máquina de estados táctil, pura)         │
│         ├─ hud: HUD 2D (joystick, ROMPER/PONER, formularios y partículas)   │
│         ├─ ray::raycast (DDA voxel cámara→objetivo, pura)                    │
│         ├─ solo::LocalClock: día/noche local → sky::sun_ratio cada frame     │
│         ├─ lphys: cuerpo del jugador (gravedad, colisión, daño por caída)    │
│         └─ world::WorldState (réplica del Map + registro CPU de mallas para  │
│              re-subida tras Suspended/Resumed + diffs→mallado + ediciones    │
│              locales apply_local_edit: cavar/colocar)                        │
└──────────────────────────────────────────────────────────────────────────────┘

  [futuro, cable listo]  hilo "landroid-net" (net): runtime tokio
    current_thread + lclient::Client (127.0.0.1:30000) + reconexión con
    backoff exponencial (1 s → 15 s); AppEvent vía EventLoopProxy.
    NO se lanza en el arranque (modo solo).
```

Módulos (los puros se testean en host; la ruta GPU se prueba en dispositivo
y en el emulador de CI):

| Módulo | Rol |
|---|---|
| `controls` | Máquina de estados táctil (joystick/swipe/tap + botones del HUD). Pura. `ControlsConfig` opcional en `controls.toml` (sensibilidad y tap; junto a los mods). |
| `hud` | HUD visible: geometría del joystick + botones ROMPER/PONER, fuente bitmap 5×7, malla 2D en clip space, formularios de mods (hit-test + overlay) y partículas proyectadas (pura; `app` la convierte a `lrender::OverlayMesh`). |
| `ray` | Raycast voxel DDA (Amanatides & Woo). Pura. |
| `solo` | Mundo local instantáneo (generación + mallado + reloj día/noche + spawn real). Pura. |
| `sky` | `sun_ratio` (curva upstream `daynightratio.h`, port de `llight`) + cielo interpolado. Pura. |
| `world` | Réplica del `Map`, registro CPU de `BlockMesh`, diffs→mallado, ediciones locales (`apply_local_edit`). Pura. |
| `diag` | Logger de diagnóstico a `/sdcard/Download/luanti-log.txt` (buffer + flush + rotación; rutas inyectables para tests). Pura. |
| `boot` | Política de fallback de backends GPU del bootstrap (GLES primero; retry una vez con Vulkan+GLES; backoff real por tiempo; callables inyectables, testeable sin GPU). Pura. |
| `device_info` | Perfil del dispositivo (propiedades del sistema vía FFI del NDK) para el diagnóstico a distancia (Gate 0). Formateo puro testeable en host; la lectura real es Android. |
| `solo_mods` | Mods Luau del modo solo: carga, capacidades + segunda barrera, contenido de mods, hooks (`on_generate`, `on_node_change`, `on_timer`, `on_form_event`), hot reload, comandos (`SetNode`, `Log`, `Chat`, `ScheduleTimer`, `SetPhysics`, entidades, metadatos, `RegisterEngineHook`), física de entidades con `lphys`, estado visual (`VisualState`). |
| `net` | Hilo tokio: conexión, recepción, `send_edit`, reconexión. **No se lanza en el arranque** (queda para el switch futuro con servidor). |
| `app` | `ApplicationHandler`: ciclo de vida Resumed/Suspended, frame loop, física del jugador, aplicación de cámara de mods, overlays, taps/ediciones locales. Android. |
| `window_handle` | `OwnedWindowHandle` (FFI `ANativeWindow_acquire/release`). Android. |
| `lib.rs` | Doc del crate + `android_main` (entrada nativa). |

## Controles táctiles (mapeo elegido)

Propuesta Minecraft-mobile, con física de vóxeles (`lphys`) y HUD visible:

| Gesto | Zona | Acción |
|---|---|---|
| Botón **ROMPER** (visible, abajo-derecha) | Mitad **derecha** | **Cavar**: raycast DDA (alcance 6 bloques) → edición local `apply_local_edit(pos, air)`. La acción se encola al soltar el dedo dentro del botón. |
| Botón **PONER** (visible, abajo-derecha) | Mitad **derecha** | **Colocar**: raycast → cara adyacente → edición local `apply_local_edit(adj, stone)` (v1 sin inventario). |
| Dedo + arrastre | Mitad **izquierda** | Joystick virtual **visible** (base + knob que siguen el dedo; en reposo se marca la posición sugerida abajo-izquierda): movimiento en el plano horizontal relativo a la cámara (`adelante`/`strafe`); la gravedad y las colisiones las aplica `lphys`. |
| Dedo + swipe | Mitad **derecha** | Mirar: yaw/pitch (0.22 °/px; pitch clamp ±90° en `lrender::Camera`). |
| Tap rápido | Mitad **derecha** | **Cavar** (complementa al botón ROMPER): raycast → edición local. |
| Segundo dedo | Mitad **derecha** | **Colocar** (complementa al botón PONER): raycast → cara adyacente. El segundo dedo queda "consumido" (no mira). |

Reglas: los **botones del HUD tienen prioridad** sobre las zonas (un toque que
nace dentro de ROMPER/PONER lo pisa: no mira, no cava por tap); la zona se
fija por la mitad del ancho **en el instante del toque**; tap = movimiento
< 14 px y duración < 350 ms; el joystick se normaliza al disco unitario con
el radio del layout (`hud::HudLayout::joystick_radius`, proporcional al lado
menor de la pantalla — bug de ejes invertidos corregido en el Gate 3: el eje
es `(adelante, strafe)`, no al revés). Todo el estado es
`controls::TouchControls` (pura, testeable; el tiempo lo aporta el llamador).
`ControlsConfig` (`controls.toml` opcional junto a los mods) permite ajustar
la sensibilidad de mirada, el slop y la duración máxima del tap; la velocidad
del jugador sale de `lphys` (y del override `SetPhysics` de mods).

El HUD se dibuja con el pipeline overlay 2D de `lrender` (quads con color en
clip space, blending alfa, sin depth — `lrender::OverlayMesh`): botones
semitransparentes con etiqueta en fuente bitmap 5×7 (ROMPER rojo / PONER
verde, feedback al pisarlos) + joystick (abanicos de 12 segmentos). Encima se
dibujan las partículas proyectadas y los formularios abiertos de mods. Los
bloques se dibujan con **color plano por contenido** (`ContentDefinition::color`
→ color de vértice; sustituto v1 de texturas: hierba verde, tierra marrón,
piedra gris, agua azul, bedrock gris oscuro).

Las ediciones locales hacen cumplir las reglas de `world::WorldState::
apply_local_edit`: el bedrock y el agua **no se cavan** (como upstream);
colocar piedra solo sobre celdas no sólidas (aire/agua); fuera del mundo
cargado no hay efecto (sin bloques flotantes). Las denegaciones son
silenciosas (se registran en el log de diagnóstico).

## Mods en modo solo

Los mods viven en `/sdcard/Download/luanti-mods` (mismo permiso de
almacenamiento que el logger); si el directorio no existe en el primer
arranque se siembra un mod de ejemplo. Se ejecutan en el hilo del event loop
con el runtime **Luau** de `lmods` (sin WASM), con presupuesto de
instrucciones y la misma doble barrera de capacidades que `lserver` (el VM
filtra al encolar y el host revalida contra el manifiesto).

- Hooks: `on_generate` (antes de iluminar/mallar), `on_node_change` (tras una
  edición local), `on_timer`, `on_form_event`, `on_reload`, más
  `RegisterEngineHook` despachado en el tick.
- Comandos aplicados: `SetNode` (reglas de edición local), `Log`/`Chat` (al
  log de diagnóstico), `ScheduleTimer`, `SetPhysics` (jugador local o
  entidades), `SpawnEntity`/`RemoveEntity`/`TeleportEntity`/
  `SetEntityVelocity`/`DamageEntity` (entidades simuladas con `lphys`),
  `SetNodeMetadata`/`RemoveNodeMetadata`, `RegisterEngineHook` y los comandos
  visuales de la capa visual 2 (partículas, formularios, cámaras).
- Subset no disponible en modo solo: inventario/crafteo, `RegisterItem` y
  efecto visual de `SetWeather` (se loguean y se ignoran).
- Hot reload: `notify` 9 con fallback a polling (best effort en `/sdcard`);
  si la recarga falla se conserva la instancia anterior. El contenido de mods
  no se re-registra (requiere reiniciar).

## Día/noche local

`solo::LocalClock`: hora del mundo normalizada (`0.0` medianoche, `0.5`
mediodía) que avanza con el tiempo real transcurrido — un día completo =
`solo::DAY_DURATION_SECS` = **1200 s** (el default de Luanti: 20 min) — y
arranca en `solo::SOLO_START_TIME` = **0.25** (madrugada, sol al 93.75%).
La hora alimenta [`sky::sun_ratio`] (la curva suave upstream, idéntica a
`llight::DayNightCycle::sun_ratio`: mediodía 1.0, medianoche 0.175) →
`RenderSettings::with_sun_ratio` + `sky::sky_color` (cielo/noche interpolado,
que lrender usa además como color de limpieza) cada frame. El reloj no se
pausa al suspender (el mundo "sigue el tiempo" en segundo plano). Con el
arranque documentado, el atardecer llega ~10 min después de abrir la app.

En un futuro modo red, `TOCLIENT_TIME_OF_DAY` del servidor actualizaría la
misma hora (gate `daynight.enabled = true` en `luanti.toml`).

## Compilación del APK

> **ORDEN DEL PROPIETARIO: estos comandos se ejecutan solo en CI o en un
> equipo de desarrollo; está prohibido ejecutarlos (y cualquier `cargo`,
> Gradle, NDK o emulador) en el teléfono.**

Requisitos: JDK 17, NDK r29 (`29.0.14206865`), `cargo-ndk` 4.1.2, Gradle
wrapper commiteado (no se necesita Gradle local). Solo `arm64-v8a`.

```sh
cd crates/landroid
# 1. Librería nativa (libmain.so) con cargo-ndk:
cargo ndk -t arm64-v8a --platform 26 \
    -o android/app/src/main/jniLibs/ \
    build --release --manifest-path ../../Cargo.toml -p landroid
# 2. APK con el wrapper commiteado:
cd android && ./gradlew assembleDebug
# → android/app/build/outputs/apk/debug/app-debug.apk
```

El CI (`.github/workflows/ci.yml`) compila el APK debug, corre el **Gate 2**
(smoke en emulador Android con captura y logcat limpio) y genera además el
APK release sin firmar (`app-release-unsigned.apk`) con md5. Verificación
rápida del target Android sin NDK local: `~/bin/android-check.sh landroid`
(en el Codespace del proyecto).

## Prueba en el dispositivo (LAVA Android 12)

**Ya NO necesita servidor**: el modo solo genera el mundo en el propio
teléfono.

1. Copia el APK al teléfono y ábrelo (o `adb install app-debug.apk`).
2. Abre **Luanti**: al primer frame se genera el mundo local (1-2 s con
   logs `landroid: solo world generated` en logcat) y ya se puede mover,
   mirar, cavar y colocar con el HUD; la física (gravedad/colisión) está
   activa.
3. Mods: copia mods a `/sdcard/Download/luanti-mods` (permiso de archivos);
   en el primer arranque se crea ahí un mod de ejemplo.
4. Logs: `adb logcat -s landroid` (paranoid-android → logcat) y el archivo
   `/sdcard/Download/luanti-log.txt`.

El mundo es efímero: cada arranque genera el mismo mundo (semilla constante)
SIN los edits de la sesión anterior.

## Diagnóstico en el dispositivo (logger a archivo + fallback GPU)

Cuando la app no tiene WiFi/PC para `adb logcat` (p. ej. **pantalla negra**),
la app se diagnostica a sí misma:

1. **Permiso "todos los archivos" (una sola vez)**: Ajustes → Apps →
   **Luanti** → Permisos → Archivos y medios → **"Permitir
   administración de todos los archivos"**. Sin él, el intento de
   escritura falla y el error queda logueado (la app NO crashea).
2. **El log**: `/sdcard/Download/luanti-log.txt` — líneas
   `[  1234ms] mensaje` (ms desde el arranque), con flush en cada
   milestone/error y periódico (~2 s). Al reabrir la app, el log anterior
   se conserva en `/sdcard/Download/luanti-log-prev.txt` (uno solo).
   Desde Termux (con el montaje de almacenamiento de Termux):
   `~/storage/downloads/luanti-log.txt`.
3. **Qué se registra**: `android_main` start, **perfil del dispositivo**
   (modelo/SoC/Android/ABI, Gate 0), creación de ventana, cada intento de
   bootstrap GPU (backends + error exacto: variante + mensaje), **sondeo
   de adapter** (nombre/driver/backend/límites clave, Gate 0), éxito con
   nombre/driver del adapter, generación del mundo (duración +
   chunks/mallas), subida inicial de chunks, **primer frame renderizado**
   (t ms), `SurfaceOutdated/Lost/Validation`, eventos Suspended/Resumed/
   CloseRequested, taps (ediciones y denegaciones), **pánicos de Rust**
   (hook con ubicación), errores del event loop y logs/errores de mods. Cada
   línea se espeja también a logcat (paranoid-android sigue como estaba; el
   archivo es adicional).
4. **GLES primero + fallback wide** (decisión 2026-12-19, gate de
   verificación del APK): el bootstrap primario usa **solo GLES** — el
   cliente Android oficial de Luanti enlaza exclusivamente GLES (verificado
   en su APK arm64) y un SIGSEGV nativo del driver Vulkan (sospechoso #1:
   MTK mt6765) mataría el proceso antes de que el fallback por `Err` pueda
   correr. Si el bootstrap GLES falla, se loguea el error y se reintenta
   **una vez** con un instance **Vulkan+GLES** (handle/surface recreados
   limpios entre intentos). Antes de cada intento hay un **sondeo de
   adapter** (Gate 0: nombre/driver/límites clave al archivo de
   diagnóstico). Si ambos fallan: degrada a pantalla negra con logs
   (`BootstrapAll`, cero pánico). Además, `lrender` instala un handler de
   errores wgpu **no fatal** (loguea en vez de paniquear: los errores de
   validación ya no matan el proceso) y hay un **hook de pánico** que
   escribe los pánicos de Rust con su ubicación en el archivo.
5. **Backoff REAL de reintentos** (fix del spin de GPU, 2026-12-18):
   cuando todos los backends fallan, la app ya NO reintenta a 60 Hz
   (el throttle viejo contaba frames y el bucle de redraw sin surface no
   lo pacea el vsync: el log del propietario mostraba reintentos cada
   ~150 ms — CPU/batería). Ahora el backoff es por **tiempo**
   (`boot::boot_retry_delay`: 2 s, 3 s, 4 s, 5 s) y tras
   `boot::BOOT_RETRY_MAX_ATTEMPTS` = **5 fallos consecutivos** la app se
   rinde con un log claro hasta el próximo `Resumed` (que resetea el
   presupuesto).

El orquestador lee el log desde Termux con
`~/storage/downloads/luanti-log.txt` (y `luanti-log-prev.txt` para el
arranque anterior).

### Root cause de la pantalla negra encontrada (fix 2026-12-18)

El log del propietario (LAVA LZX407, Android 12, GPU MediaTek mt6765)
mostraba en **todos** los intentos (Vulkan+GLES y GLES-only):

```text
Bootstrap(NoDevice(RequestDeviceError { inner: Core(LimitsExceeded(FailedLimit {
    name: "max_inter_stage_shader_variables", requested: 16, allowed: 15 })))}))
```

**De dónde sale el 16** (todo citado del fuente wgpu 31.0.1 del registry):

* `lrender::Renderer::bootstrap` pedía el device con
  `wgpu::DeviceDescriptor::default()`. Ese descriptor trae
  `required_limits: Limits::default()` (derive en
  `wgpu-types-31.0.1/src/device.rs:36-51`), y `Limits::default()` es la
  tabla `Limits::defaults()` de wgpu
  (`wgpu-types-31.0.1/src/limits.rs:372-376`), que pide
  `max_inter_stage_shader_variables: 16`
  (`wgpu-types-31.0.1/src/limits.rs:482`). **El 16 no lo ponía nuestro
  código: es la tabla de defaults de wgpu.**
* `request_device` valida las requested contra las del adapter **sin
  clamp**: `wgpu-core-31.0.1/src/instance.rs:1395-1403` →
  `validate_device_descriptor` → `check_limits(&desc.required_limits,
  &caps.limits)` (`wgpu-core-31.0.1/src/instance.rs:1384-1386`;
  `check_limits` en `wgpu-core-31.0.1/src/limits.rs:61-73` delega en
  `Limits::check_limits_with_fail_fn`,
  `wgpu-types-31.0.1/src/limits.rs:929-948`: un campo tipo máximo falla
  si requested > allowed) y devuelve `LimitsExceeded` entero.
* **Por qué 15**: el MTK mt6765 reporta 15 en ambos backends. Vulkan:
  `min(max_vertex_output_components, max_fragment_input_components) / 4 - 1`
  (`wgpu-hal-31.0.1/src/vulkan/adapter.rs:1940-1944`). GLES: **fallback
  hardcodeado 15** cuando `GL_MAX_VARYING_COMPONENTS` devuelve 0 (la
  constante está deprecada desde GL 3.2 core y los contextos core profile
  no la exponen; `wgpu-hal-31.0.1/src/gles/adapter.rs:875-886`). O sea:
  el pedido (16) no cabía en el allowed (15) y `request_device` moría
  antes de crear device, shader o pipeline — en los dos backends.

**El fix** (`lrender/src/gpu.rs`, función `device_limits_for`): el
descriptor del bootstrap ya no usa las limits default a secas, sino
`Limits::default().or_worse_values_from(&adapter.limits())` — el clamp
genérico que el propio wgpu documenta para esto
(`wgpu-types-31.0.1/src/limits.rs:985-1001`: "for clamping requests for
values beyond the supported limits"): `min` por campo en las limits
máximo y `max` en las alignment (que son mínimos). Resultado: en un
adapter de 15 se pide 15 (el bootstrap pasa); en un adapter con limits
mayores se conserva el pedido de la tabla (no se degrada nada). El test
`device_limits_clamp_to_a_minimal_adapter` verifica el clamp contra la
**misma** validación que ejecuta wgpu-core
(`check_limits_with_fail_fn`), y
`default_limits_reproduce_the_black_screen_failure` reproduce el fallo
original (16 vs 15). No se bajó ninguna feature.

**Segundo síntoma del mismo log** (fix en `landroid`): `tap: no target
within reach` — el spawn fijo `y = 48` quedaba ~10 bloques sobre el
terreno real (surface ≈ 38 con `solo::SOLO_SEED`) y el alcance del
raycast es 6 (`ray::MAX_REACH`), así que ningún tap llegaba al suelo.
El spawn ahora es `solo::spawn_position`: superficie real
(`TerrainGenerator::surface_height` en `solo::SPAWN_XZ`) +
`solo::SPAWN_ABOVE_SURFACE` = 3, clamped al mundo generado; se loguea en
el archivo de diagnóstico (`spawn: (x, y, z) = surface+3`).

## Tests

`cargo test -p landroid` (solo CI; nunca en el teléfono): `controls` (estados del joystick/swipe/tap,
deltas, límites, **botones del HUD: press/release dentro-fuera, prioridad
sobre las zonas, joystick visual clampado**, `ControlsConfig` TOML), `hud`
(geometría del layout, hit-test de botones, fuente bitmap, malla overlay con
colores finitos y clip-space, formularios y partículas), `ray` (DDA:
acierto/fallo/bordes/coordenadas negativas, contra un `Map` de prueba),
`solo` (generación determinista por semilla, radio/bordes, mallado inicial
completo, reloj día/noche inyectable con extremos y monotonía, spawn
surface+offset con clamps, tap-al-suelo por raycast real y **luz solar
horneada antes del mallado**), `world` (diffs Map→chunks, mallado con vecinos
cruzados, registro CPU, ediciones locales → dirty → re-malla), `sky` (curva
día/noche), `net` (backoff, config, spawn+shutdown del hilo), `diag`
(formateo de líneas, rotación del previo, retención del buffer ante fallos
de IO con ruta inyectable —nunca `/sdcard`—, tope de memoria y flush
periódico), `boot` (política de fallback con bootstrap inyectable/falso:
retry exactly-once, ambos errores reportados; backoff REAL de reintentos:
schedule 2-5 s, rendición acotada), `device_info` (formateo del perfil) y
`solo_mods` (carga de mods, capacidades, hooks `on_generate`/
`on_node_change`/`on_timer`/`on_form_event`, física/entidades, hot reload,
estado visual). Nada de tests GPU (la CI no tiene GPU; el Gate 2 usa el
emulador). En `lrender` (CI): el clamp de limits del bootstrap
(`device_limits_for`) se testea contra la misma validación de wgpu-core
(`check_limits_with_fail_fn`) sin GPU.
