# RESUME — sesión nueva del orquestador (LECTURA OBLIGATORIA AL ARRANCAR)

Eres el orquestador del proyecto de migración de Luanti a Rust. Esta sesión
vive en el **GitHub Codespace** (`/workspaces/luanti`) — reemplazó a la sesión
del teléfono el 2026-12-18 (decisión del propietario: el teléfono no debe
cargar con la compilación ni con el trabajo del agente; solo prueba la app).

## Lee en orden (tu onboarding completo)
1. `NOTES.md` — bitácora completa (fases, decisiones, infraestructura, lecciones)
2. `AGENTS.md` — contrato de agentes (ownership, modo de verificación, calidad)
3. `git log --oneline -12` — estado reciente

## Estado actual (2026-12-19: gates completados, APK final EN MASTER + release)
- **Master = `01f94912e`** (wip/fase7a-gates mergeada fast-forward, árbol idéntico,
  CI de master VERDE run 50432636707: check+android-check+android-apk+
  android-emulator-smoke). Rama wip borrada.
- **APK FINAL verificado**: artifact `luanti-android-debug` del run 50432636707
  = **md5 `fcec8e10f8ed6197998bb41c814c2925`** (7,180,999 bytes). Gate 1 PASS
  (check-apk.sh vs oficial). Gate 2 PASS (emulador CI: first frame rendered,
  logcat limpio, evidencia en artifact `emulator-smoke-evidence`).
- **Descarga pública para el propietario** (repo público, sin login):
  https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-19-gates
  (asset `luanti-fase7a-2026-12-19-arm64.apk`; md5 de la descarga verificada
  contra el artifact de CI). Mismo paquete/firma que el APK anterior → en el
  teléfono instala COMO ACTUALIZACIÓN (sin desinstalar).
- **Gate 3 pendiente**: el propietario instala y prueba. Si falla: el log
  (`/sdcard/Download/luanti-log.txt`) ahora trae perfil de dispositivo +
  sondeo de adapter + pánicoS con ubicación (Gate 0) → el fallo queda
  localizado sin adb. Pedírselo desde Termux: `~/storage/downloads/luanti-log.txt`.
- Histórico de la sesión (debug + fixes): ver debajo.
- **Fase 6 COMPLETA** (motor): 14 crates, ~40k líneas, 661+ tests CI-verificados.
- **Fase 7a en curso** (frontend Android `landroid`): modo solo + red, controles
  táctiles, día/noche local, logger a `/sdcard/Download/luanti-log.txt`.
- **2026-12-19 (esta sesión): gates de verificación + 4 fixes reales.** El
  propietario probó el APK 7.1MB (md5 8a65a21b, master 5991b1c) en su LAVA
  LZX407 y SIGUE crasheando. Se construyeron los gates acordados y el emulador
  del Codespace (KVM, api-31 x86_64, APK arm64 vía traducción ARM→x86) replicó
  el crash y cazar 4 bugs (detalles + evidencias en NOTES.md, entrada
  2026-12-19):
  - **Fix A**: `lrender` instala handler de errores wgpu NO fatal (el default
    PANIFICA ante Validation Error — mataba el proceso).
  - **Fix B**: GLES PRIMERO en `landroid` (oficial Luanti = solo GLES; el
    SIGSEGV nativo del driver Vulkan MTK no lo atrapa el fallback por Err).
  - **Fix C (EL CRASH DEL TELÉFONO)**: buffers chunk-vertices/indices sin
    `COPY_DST` → `write_buffer` = Validation Error = pánico = crash tras el
    bootstrap. Corregido (`VERTEX|COPY_DST`, `INDEX|COPY_DST`).
  - **Fix D (terreno negro con sol)**: `lmesh` hornéaba la luz del nodo sólido
    (siempre 0 en el modelo Luanti/llight); ahora usa el nodo VECINO mirado
    (`neighbor_light_at`, como upstream) + el modo solo corre
    `llight::propagate_light` antes del mallado.
  - **Gate 0**: `landroid::device_info` (perfil del dispositivo al log), hook
    de pánico en `android_main`, sondeo de adapter pre-bootstrap.
  - **Gate 1**: `tools/check-apk.sh` — checklist de empaquetado vs el APK
    oficial de Luanti (nuestro APK: idéntico en lo importante; PASS).
  - **Gate 2 oficial**: job `android-emulator-smoke` en ci.yml (emulador
    headless manual en ubuntu-latest con KVM real; verificación estática pid +
    logcat limpio + "first frame rendered"; evidencia screenshot/logcat/
    luanti-log siempre subida).
- Smoke del emulador del Codespace (debug): app viva+enfocada, first frame,
  tap→edit contra el terreno, 0 errores wgpu, captura con cielo+horizonte+
  terreno iluminado (revisada por el orquestador propietario).

## Pendientes INMEDIATOS (en orden)
1. **Gate 3 (propietario)**: instalar el APK del release y probar. Debe ver
   cielo + terreno gris iluminado (v1 sin texturas) + horizonte; tap = cavar,
   dos dedos = colocar, joystick izq. = volar, swipe der. = mirar. Si crashea
   o sale negro: pedir el log (trae el diagnóstico Gate 0) ANTES de tocar código.
2. Después: **fase 7b** (HUD inventario/crafteo — cable 0x8007-0x800A ya en
   master) → juego por defecto (Luau) → SRP-6a/TLS.
3. Ideas registradas (no urgentes): el APK local del Codespace sale 11 MB
   (intermediates gradle viejos) vs 6.9 MB el de CI (limpio) — usar siempre el
   artifact de CI para entregar; `cargo test` host tras borrar `debug/` tarda
   la primera vez.

## Infraestructura (tu casa)
- **Codespace**: rust 1.100.1, node 24, NDK r29 en `~/android-sdk` (con
  system-images android-31 + emulator instalados para debug local), gradle
  wrapper + cachés, caché cargo en `/workspaces/luanti-target` (ojo: se borró
  `debug/` el 2026-12-19 para liberar disco; los tests host tardan más la
  primera vez). `sudo` SIN contraseña (útil: `sudo chmod 666 /dev/kvm` — el
  usuario NO está en el grupo kvm). Disco: 32G, ~5-7G libres tras limpiar los
  worktrees viejos (luanti-lnet/lrender/lserver borrados el 2026-12-19).
- **La sesión opencode vive en tmux** (`tmux attach -t opencode`;
  `~/start-opencode.sh` la recrea). Cerrar la pestaña NO la mata: el Codespace
  se duerme a los 60 min de idle (estado persiste; despierta en ~30-60 s).
- **CI GitHub**: puerta pesada (fmt+clippy+build+test --no-fail-fast +
  android-check + android-apk + android-emulator-smoke). Push a `wip/*` =
  verificación; master solo con CI verde + árbol idéntico verificado.
- **Teléfono del propietario**: LAVA LZX407, Android 12 (API 31), GPU MediaTek
  mt6765 (PowerVR, Vulkan roto/limitado: GLES primero), 3.8GB RAM, SIN WiFi
  estable, SIN PC. Solo instalación/prueba de APKs. Log de diagnóstico legible
  desde Termux: `~/storage/downloads/luanti-log.txt`.

## Lecciones críticas (no repasar)
- NO relanzar agentes por "silencio" (sobreviven reinicios del servidor; sus
  fases de lectura parecen muerte). Dos colisiones ocurrieron y se resolvieron.
- NUNCA entregar un APK sin verificación (Gate 1 checklist + Gate 2 emulador):
  dos bugs de empaquetado y el crash COPY_DST llegaron al propietario antes de
  que existiera el gate.
- El handler default de wgpu PANIFICA ante errores de validación: cualquier
  envoltura de wgpu debe instalar su handler (fix A).
- La luz de las caras en voxel engines vive en el nodo VECINO mirado, no en el
  sólido (fix D): portar el modelo de luz completo, no solo su almacenamiento.
- El emulador de CI/debug necesita: `hide_error_dialogs=1`,
  `immersive_mode_confirmations=confirmed` (secure), `appops set <pkg>
  MANAGE_EXTERNAL_STORAGE allow` (logger a /sdcard) y `-gpu swiftshader_indirect`.
- Respuestas directas a preguntas simples: pocas órdenes, contexto primero.
- El propietario quiere: velocidad, explicaciones en cristiano, y que SU
  teléfono quede libre. Honesty sobre límites > promesas gonadas.
- NO usar `read` sobre imágenes/capturas en esta sesión (el filtro de imágenes
  del proveedor falló el 2026-12-19); analizar capturas con Python (histogramas
  de píxeles: /tmp/opencode/png-hist.py y png-rows.py del debugging).

## Tu primera acción
Responde al propietario con el estado de los gates y el APK final (si master
ya está verde): md5 + dónde descargarlo + qué debe esperar ver (cielo +
terreno gris + taps). Si la CI del emulador falló: diagnóstico con los logs
del run + artifact de evidencia antes de cualquier otra cosa.