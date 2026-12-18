# landroid — frontend Android jugable del motor Luanti en Rust

La app COMPLETA (fase 7): **modo solo** — mundo local instantáneo SIN
servidor — con controles táctiles, día/noche local y ediciones locales,
empaquetada como APK arm64. Al abrirla ya hay mundo: volar, mirar, cavar y
colocar sin dependencia alguna (el cliente de red `lclient`/`net` queda en el
crate, testeado, para el switch futuro cuando exista infra de servidor).

- **Stack**: GameActivity (AGDK, `androidx.games:games-activity:4.4.0`) +
  winit 0.30 (feature `android-game-activity`) + wgpu 31 (vulkan+gles, vía
  [`lrender`](../lrender)) + [`lworldgen`](../lworldgen) (generación del
  mundo local) + [`lmesh`](../lmesh) (mallado) — spike de investigación
  verificado 2026-12-18, ver `NOTES.md`.
- **Paquete Java**: `dev.luanti.landroid` (elección documentada; `MainActivity`
  es una shell mínima de ~60 líneas del ejemplo known-good
  `rust-mobile/rust-android-examples` → `agdk-winit-wgpu`).

## Modo solo (el arranque)

En el primer `Resumed` la app genera el mundo local (antes del primer
render): terreno [`lworldgen`](../lworldgen) —el mismo generador
determinista que usa `lserver`— con semilla documentada (`solo::SOLO_SEED`)
y radio `solo::SOLO_RADIUS = 2` chunks (5×5 columnas × 4 niveles Y = 100
chunks, 409 600 nodos). Generación y mallado van en paralelo (rayon); el
mundo se vuelca en la réplica de `world::WorldState` y se malla completo
con adyacencia cruzada entre chunks.

**Qué NO es** (límites documentados, no son bugs):

1. **Sin guardado/carga**: el mundo es efímero por sesión — al cerrar la app
   se pierden los edits (`lpersist` es de `lserver`).
2. **Sin multijugador**: un solo jugador, sin servidor.
3. **Mundo acotado**: editar fuera del mundo cargado se rechaza (no se crean
   bloques flotantes en chunks sin cargar).
4. **Sin gravedad/colisiones**: vuelo libre (como v1; física diferida).
5. **Sin HUD**, **sin texturas** (colores sólidos, como v1) y **sin input de
   semilla** (constante `SOLO_SEED`; pantalla de conexión diferida).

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
│         ├─ controls::TouchControls (máquina de estados táctil, pura)         │
│         ├─ ray::raycast (DDA voxel cámara→objetivo, pura)                    │
│         ├─ solo::LocalClock: día/noche local → sky::sun_ratio cada frame     │
│         └─ world::WorldState (réplica del Map + registro CPU de mallas para  │
│              re-subida tras Suspended/Resumed + diffs→mallado + ediciones    │
│              locales apply_local_edit: cavar/colocar)                        │
└──────────────────────────────────────────────────────────────────────────────┘

  [futuro, cable listo]  hilo "landroid-net" (net): runtime tokio
    current_thread + lclient::Client (127.0.0.1:30000) + reconexión con
    backoff exponencial (1 s → 15 s); AppEvent vía EventLoopProxy.
    NO se lanza en el arranque (modo solo).
```

Módulos (los puros se testean en host; la ruta GPU se prueba en dispositivo):

| Módulo | Rol |
|---|---|
| `controls` | Máquina de estados táctil (joystick/swipe/tap). Pura. |
| `ray` | Raycast voxel DDA (Amanatides & Woo). Pura. |
| `solo` | Mundo local instantáneo (generación + mallado + reloj día/noche). Pura. |
| `sky` | `sun_ratio` (curva upstream `daynightratio.h`, port de `llight`) + cielo interpolado. Pura. |
| `world` | Réplica del `Map`, registro CPU de `BlockMesh`, diffs→mallado, ediciones locales. Pura. |
| `diag` | Logger de diagnóstico a `/sdcard/Download/luanti-log.txt` (buffer + flush + rotación; rutas inyectables para tests). Pura. |
| `boot` | Política de fallback de backends GPU del bootstrap (retry una vez con solo-GLES; callables inyectables, testeable sin GPU). Pura. |
| `net` | Hilo tokio: conexión, recepción, `send_edit`, reconexión. **No se lanza en el arranque** (queda para el switch futuro con servidor). |
| `app` | `ApplicationHandler`: ciclo de vida Resumed/Suspended, frame loop, edits locales. Android. |
| `window_handle` | `OwnedWindowHandle` (FFI `ANativeWindow_acquire/release`). Android. |
| `lib.rs` | Doc del crate + `android_main` (entrada nativa). |

## Controles táctiles (mapeo elegido)

Propuesta Minecraft-mobile, adaptada a vuelo libre v1:

| Gesto | Zona | Acción |
|---|---|---|
| Dedo + arrastre | Mitad **izquierda** | Joystick virtual: vuelo libre. Arriba = volar hacia donde miras (el eje se aplica a `forward` de la cámara, incluida su componente vertical; strafe a `right`). |
| Dedo + swipe | Mitad **derecha** | Mirar: yaw/pitch (0.22 °/px; pitch clamp ±90° en `lrender::Camera`). |
| Tap rápido | Mitad **derecha** | **Cavar**: raycast DDA (alcance 6 bloques) → edición local `apply_local_edit(pos, air)`. |
| Segundo dedo | Mitad **derecha** | **Colocar**: raycast → cara adyacente → edición local `apply_local_edit(adj, stone)` (v1 sin inventario). El segundo dedo queda "consumido" (no mira). |

Reglas: la zona se fija por la mitad del ancho **en el instante del toque**;
tap = movimiento < 14 px y duración < 350 ms; el joystick se normaliza al
disco unitario con radio 140 px. Todo el estado es `controls::TouchControls`
(pura, testeable; el tiempo lo aporta el llamador).

Las ediciones locales hacen cumplir las reglas de `world::WorldState::
apply_local_edit`: el bedrock y el agua **no se cavan** (como upstream);
colocar piedra solo sobre celdas no sólidas (aire/agua); fuera del mundo
cargado no hay efecto (sin bloques flotantes). Las denegaciones son
silenciosas (sin HUD no hay dónde reportarlas).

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

Verificación rápida del target Android sin NDK local (Codespace del
proyecto): `~/bin/android-check.sh landroid`.

## Prueba en el dispositivo (LAVA Android 12)

**Ya NO necesita servidor**: el modo solo genera el mundo en el propio
teléfono.

1. Copia el APK al teléfono y ábrelo (o `adb install app-debug.apk`).
2. Abre **Luanti**: al primer frame se genera el mundo local (1-2 s con
   logs `landroid: solo world generated` en logcat) y ya se puede volar,
   mirar, cavar (tap derecho) y colocar (segundo dedo derecho).
3. Logs: `adb logcat -s landroid` (paranoid-android → logcat).

El mundo es efímero: cada arranque genera el mismo mundo (semilla
constante) SIN los edits de la sesión anterior.

## Diagnóstico en el dispositivo (logger a archivo + fallback GPU)

Cuando la app no tiene WiFi/PC para `adb logcat` (p. ej. **pantalla
negra**), la app se diagnostica a sí misma:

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
3. **Qué se registra**: `android_main` start, creación de ventana, cada
   intento de bootstrap GPU (backends + error exacto: variante +
   mensaje), éxito con nombre/driver del adapter, generación del mundo
   (duración + chunks/mallas), subida inicial de chunks, **primer frame
   renderizado** (t ms), `SurfaceOutdated/Lost/Validation`, eventos
   Suspended/Resumed/CloseRequested, taps (ediciones y denegaciones) y
   errores del event loop. Cada línea se espeja también a logcat
   (paranoid-android sigue como estaba; el archivo es adicional).
4. **Fallback de backend GPU** (sospechoso #1 del negro: driver Vulkan
   MTK mt6765): si el bootstrap con el instance original (Vulkan+GLES)
   falla, se loguea el error y se reintenta **una vez** con un instance
   nuevo de **solo GLES** (handle/surface recreados limpios entre
   intentos). Si gana el fallback, los reintentos siguientes usan GLES
   también. Si ambos fallan: degrada a pantalla negra con logs
   (`BootstrapAll`, cero pánico).

El orquestador lee el log desde Termux con
`~/storage/downloads/luanti-log.txt` (y `luanti-log-prev.txt` para el
arranque anterior).

## Tests

`cargo test -p landroid` (CI): `controls` (estados del joystick/swipe/tap,
deltas, límites), `ray` (DDA: acierto/fallo/bordes/coordenadas negativas,
contra un `Map` de prueba), `solo` (generación determinista por semilla,
radio/bordes, mallado inicial completo, reloj día/noche inyectable con
extremos y monotonía), `world` (diffs Map→chunks, mallado con vecinos
cruzados, registro CPU, ediciones locales → dirty → re-malla), `sky` (curva
día/noche), `net` (backoff, config, spawn+shutdown del hilo), `diag`
(formateo de líneas, rotación del previo, retención del buffer ante fallos
de IO con ruta inyectable —nunca `/sdcard`—, tope de memoria y flush
periódico) y `boot` (política de fallback con bootstrap inyectable/falso:
retry exactly-once, ambos errores reportados). Nada de tests GPU (la CI no
tiene GPU).
