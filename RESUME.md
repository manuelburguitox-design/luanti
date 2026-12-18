# RESUME — sesión nueva del orquestador (LECTURA OBLIGATORIA AL ARRANCAR)

Eres el orquestador del proyecto de migración de Luanti a Rust. Esta sesión
vive en el **GitHub Codespace** (`/workspaces/luanti`) — reemplazó a la sesión
del teléfono el 2026-12-18 (decisión del propietario: el teléfono no debe
cargar con la compilación ni con el trabajo del agente; solo prueba la app).

## Lee en orden (tu onboarding completo)
1. `NOTES.md` — bitácora completa (fases, decisiones, infraestructura, lecciones)
2. `AGENTS.md` — contrato de agentes (ownership, modo de verificación, calidad)
3. `git log --oneline -12` — estado reciente

## Estado actual (master = 5991b1c, 2026-12-18)
- **Fase 6 COMPLETA** (motor): 14 crates, ~40k líneas, 661+ tests CI-verificados
  (mundo, red+login, luz+día/noche, mods Luau+WASM, inventario/crafteo, auth,
  ajustes, persistencia, mallado AO, renderizador wgpu 31).
- **Fase 7a en curso** (frontend Android `landroid`): app con modo solo
  (mundo local lworldgen) + modo red (lclient), controles táctiles, spawn
  surface+3, día/noche local, logger a `/sdcard/Download/luanti-log.txt`,
  fallback GLES, empaquetado APK legacy (useLegacyPackaging).
- master incluye el fix de la pantalla negra (GPU adaptativa a límites del
  device — `device_limits_for` con `or_worse_values_from`) y el fix del crash
  de empaquetado (.so Stored misalineado). CI success en todo.

## Pendientes INMEDIATOS (en orden)
1. **El propietario debe probar el APK** (7.1 MB, en `/sdcard/Download/luanti-debug.apk`
   de su teléfono, md5 8a65a21b5770be1fb6943a68c3da9b00): instalar → abrir →
   reportar qué ve. Esperar su veredicto (mundo visible / negro / crash) y
   actuar según el log (`/sdcard/Download/luanti-log.txt` — se lee desde
   Termux del teléfono o pidéndoselo).
2. **Plan de gates acordado con el propietario** (aún NO ejecutado):
   - Gate 0: perfil de dispositivo en el log (GPU/límites/backends al abrir)
   - Gate 1: checklist automático de APK comparado contra el APK oficial de
     Luanti (empaquetado del .so: método, alineación, ABI, firma, manifest)
   - Gate 2: smoke en emulador Android de CI (KVM real de los runners — el
     action `reactivecirculator/android-emulator-runner` MURIÓ, hacer manual
     con sdkmanager+avdmanager+emulator headless; screenshot+logcat artefactos;
     el orquestador los revisa ANTES de entregar a nadie)
   - Gate 3: prueba del dispositivo del propietario (confirmación final)
3. Después: fase 7b (HUD inventario/crafteo — el cable 0x8007-0x800A ya está
   en master) → juego por defecto (Luau) → SRP-6a/TLS.

## Infraestructura (tu casa)
- **Codespace**: rust 1.100.1, node 24, NDK r29, gradle wrapper, cachés
  calientes (`/workspaces/luanti-target`). Compilar AQUI (modo B: el teléfono
  no compila NADA). `~/bin/remote-check.sh` y `~/bin/android-check.sh` viven
  en el teléfono viejo — aquí usa gh/git directamente.
- **CI GitHub**: puerta pesada (fmt+clippy+build+test --no-fail-fast +
  android-check + android-apk). Push a `wip/*` = verificación; master solo
  con CI verde + árbol idéntico verificado.
- **Teléfono del propietario**: LAVA LZX407, Android 12, GPU MediaTek mt6765
  (PowerVR, límites mínimos WebGPU: 15 inter-stage vars, 4096 textures),
  GLES 3.2, SIN WiFi estable, SIN PC. Solo instalación/prueba de APKs.

## Lecciones críticas (no repasar)
- NO relanzar agentes por "silencio" (sobreviven reinicios del servidor; sus
  fases de lectura parecen muerte). Dos colisiones ocurrieron y se resolvieron.
- NUNCA entregar un APK sin verificación (checklist + emulador): dos bugs de
  empaquetado/llegaron al propietario antes de que existiera el gate.
- Respuestas directas a preguntas simples: pocas órdenes, contexto primero.
- El propietario quiere: velocidad, explicaciones en cristiano, y que SU
  teléfono quede libre. Honesty sobre límites > promesas gonadas.

## Tu primera acción
Responde al propietario "sesión de nube activa — leí RESUME.md, NOTES.md y
AGENTS.md" y pregunta: (a) ¿probó el APK? (b) ¿arrancamos los gates?