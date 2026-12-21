# RESUME.md — Estado del proyecto Luanti→Rust (mantenido por el supervisor/cloud agent)

Actualizado: 2026-12-21 ~21:00 UTC (cierre de la Fase 17 y publicación del APK final).

---

## ESTADO ACTUAL (2026-12-21) — FASES 1→17 HECHAS, APK FINAL PUBLICADO

- `master` incluye la Fase 17 cerrada: `fix/fase-17-ci` (CI verde en el run
  `50896137187`, 6/6 jobs: fmt+clippy+build+test, android check, APK debug,
  Gate 2 emulador, benchmarks, APK final release; 1160 tests OK / 0 fallos,
  clippy sin warnings) mergeado fast-forward con árbol idéntico.
- Release pública **`apk-2026-12-21-final`**:
  https://github.com/manuelburguitox-design/luanti/releases/tag/apk-2026-12-21-final
  - Asset instalable: `app-debug.apk`, 7.178.051 bytes,
    md5 `65ada142959021802eea7b0bd327da62` (arm64-v8a, .so Deflated, firmado debug).
  - Artefacto CI `luanti-android-release`: `app-release-unsigned.apk`
    (release sin firmar), 6.214.144 bytes, md5 `1315c846cc0eb2d82266daf31708c296`.
- Fase 17 incluye: `lfluids` (agua/lava/magma, flujo, source vs flowing,
  daño por contacto, obsidiana), `lparticles_linked` (partículas ancladas a
  nodos/entidades), `lworldgen_mods` (biomas, decoraciones, árboles, minerales,
  estructuras desde mods), `lengine_hooks` (physics_step, render_frame,
  chunk_generated, node_changed, world_tick, entity_damage, day_night),
  materiales translúcidos/emisivos en `ltextures` y post-proceso/WGSL crudo
  con consentimiento en `lshader`.
- **No hay fase en curso.** Lo siguiente es contenido y juegos por defecto
  mediante mods (Adenda 4). El texto de abajo (2026-12-20) queda como
  contexto histórico del Codespace.

---

## 1. ESTADO DE RAMAS Y COMMITS

- `master` = `c72a9d7d4` (release A3, md5 por confirmar, Gates 1+2 PASS, A3 mergeado) (release a2c, md5 `be77799a3d2e05951f95abe7783d7bc0`, Gates 1+2 PASS, **limpio, sin A3**).
- `A3 mergeado a master `c72a9d7d4` (commits sobre origin/master: 04149e451 lphys, b965040a0 jaula de capacidades + comandos/eventos física+entidades en lmods, d8ee480f4 cableo entidades y física de lphys en lserver, e67842d90 superficie real de hooks de motor y física del jugador en landroid, ae88b0b54/d26fc60dc WorldSolid pub(crate), f9786bbf5+74c80cc2a docs A3, 20f9bec1b capa 3 shaders opt-in (lshader), efc1cfcf2 integrar lshader, c7953a76d integrar SRP-6a+TLS (lsecure) y tienda de mods (lpkg), c72a9d7d4 WASM memory_max + engine hooks reales + física del jugador en landroid). Árbol limpio, pusheado a `origin/master`.
- CI sobre master `c72a9d7d4` (push pendiente de run de Actions). Gate 2 emulador pendiente.
- Per Adenda 4, el APK final debe llevar TODAS las capas antes de publicarse. A3 cerrado; siguiente: Capa visual 2, tienda de mods en APK (lpkg ya integrada), SRP-6a+TLS (lsecure ya integrado), pulido 7b, rendimiento, mod escala Technic, evolución segura (api_version, tests de contrato, LRS1).

## 2. WORKERS PARALELOS ACTIVOS (sesiones tmux `par-*`)

Lanzados el 2026-12-20 ~12:03-12:05 UTC desde `origin/master (A3 mergeado a master)` (commit f9786bbf5). Cada uno en su propio worktree `/workspaces/par/<nombre>` y rama `wip/par-<nombre>`. **Ninguno toca master ni `/workspaces/luanti` directamente.**

| Worker | Worktree | Rama | Tarea | Prompt en |
|--------|----------|------|-------|-----------|
| `par-lshader` | `/workspaces/par/lshader` | `wip/par-lshader` | Crate `crates/lshader`: efectos curados (agua/viento/glow/niebla), DSL sandboxed, WGSL crudo solo con consentimiento (`raw_shaders`), fallback seguro, tests exhaustivos. | `~/workers/lshader.txt` |
| `par-lsecure` | `/workspaces/par/lsecure` | `wip/par-lsecure` | Crate `crates/lsecure`: SRP-6a (RFC 5054) cliente+servidor, TLS con rustls+ring, framing length-prefixed, tests de integración offline (loopback + SRP sobre TLS). | `~/workers/lsecure.txt` |
| `par-lpkg` | `/workspaces/par/lpkg` | `wip/par-lpkg` | Crate `crates/lpkg`: tienda/descargador de mods estilo ContentDB (catálogo, HTTPS, sha256, zip seguro, política de capacidades, importar externos). | `~/workers/lpkg.txt` |

Cada worker debe, antes del push: `cargo fmt --all`, `cargo fmt --all -- --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate> --no-fail-fast`. Al terminar escribe `~/workers/<nombre>.md` con resumen y hash final. No edita NOTES.md ni RESUME.md.

El agente principal (`tmux opencode`) fue notificado (`QUEUED`) de que hay workers paralelos para que no duplique trabajo.

## 3. ADENDA 4 DEL PROPIETARIO (2026-12-20) — SIN JUEGO POR DEFECTO EN RUTA CRÍTICA

Se quita el "juego por defecto en Luau" de la ruta crítica. Prioridad: terminar el APK FINAL con TODAS las capas de motor/API:

1. A3 completo (física/reglas, entidades/mobs/IA, render, UI, input/controles, audio, red server-authoritative, EngineHooks reales, WASM fuel+memoria, Luau presupuesto, consentimiento de capacidades peligrosas).
2. Capa visual 2 (texturas/packs, modelos 3D+animaciones, partículas, UI avanzada, cámaras cinemáticas).
3. Capa 3 shaders opt-in (curados → DSL sandboxed → WGSL crudo solo con consentimiento).
4. Tienda/descargador de mods dentro del APK (ContentDB + importar externos verificados).
5. SRP-6a + TLS.
6. Pulido 7b (controles/HUD/colores).
7. Rendimiento máximo (opt-level=3, LTO, codegen-units=1, strip, panic=abort si tests lo permiten) + benchmarks en CI sin regresiones + API validada con mod escala Technic.
8. Evolución segura: `api_version` en `mod.toml`, tests de contrato en CI con mods de ejemplo (sin juego por defecto), LRS1 con migraciones+backup, determinismo golden, rollback conservando releases.

Los juegos por defecto y el contenido se hacen DESPUÉS del APK final o mediante mods.

## 4. PLAN PODER TOTAL — CHECKLIST DE OLAS RESTANTES

Vivo en `~/PLAN_PODER_TOTAL.md`. Olas pendientes (en orden recomendado):

| Ola | Nombre | Estado | Qué incluye (resumen) |
|-----|--------|--------|----------------------|
| A3 (cierre) | Física/entidades/hooks reales | `[~]` CI verde, pendiente Gate 1, merge, release | lphys completo, RegisterEngineHook real en landroid, WASM memory_max, consentimiento engine_hooks |
| A4 | Mundo/nodos para mods totales | `[ ]` | Metadata por nodo, inventarios por nodo, ABM, callbacks de nodo (on_dig/on_place/on_rightclick/on_punch/on_construct/on_destruct/on_timer), bulk ops, protección/dueño, chunks, biomas/clima |
| A5 | Ítems/herramientas/recetas/máquinas | `[ ]` | Ítems/armaduras/comida, grupos, stack_max, desgaste, recetas multi-ingrediente, hornos, máquinas, líquidos, nodebox/mesh, drops |
| A6 | Capa visual 2 | `[ ]` (agente principal va por aquí) | Texturas/packs/atlas, modelos 3D+animaciones, partículas, HUD/UI avanzada/formspecs, cámaras cinemáticas, render de entidades/mobs, entorno |
| A7 | Capa 3 shaders opt-in | `[ ]` (worker lshader) | Efectos curados, DSL sandboxed, WGSL crudo solo consentimiento, fallback seguro |
| A8 | Red segura + SRP-6a+TLS | `[ ]` (worker lsecure) | Canales validados, réplica de estado, privilegios, whitelist/ban, SRP-6a + TLS, anti-cheat |
| A9 | Audio | `[ ]` | Capability audio, sonidos 2D/3D, música, ambiente, backend Android, límites de voces |
| A10 | Tienda/descargador de mods en APK | `[ ]` (worker lpkg) | Catálogo ContentDB, HTTPS, sha256, zip seguro, consentimiento UI, importar externos, caché offline |
| A11 | Rendimiento + APK final + evolución segura | `[ ]` | Perfil release agresivo, APK release verificado, benchmarks CI sin regresión, api_version, tests de contrato con mods de ejemplo, LRS1 migraciones+backup, rollback |

## 5. FLUJO OBLIGATORIO POR CADA OLA (no se salta ningún paso)

1. Rama `wip/<ola-nombre>` desde `origin/master` (o desde `A3 mergeado a master` si es dependencia directa). **Nunca trabajar en master.**
2. Código + tests en la rama. Sin stubs, sin TODO/FIXME/pendiente, sin `unimplemented!`/`todo!`, sin secretos `ghp_` en el diff.
3. `cargo fmt --all` + `--check`; `cargo clippy -p <crate> --all-targets -- -D warnings`; `cargo test -p <crate> --no-fail-fast`.
4. Commit pequeño, push a `origin wip/<ola-nombre>`.
5. CI verde: fmt+clippy+build+test + Android check + APK + **Gate 2 emulador**.
6. Gate 1 vs oficial (`tools/check-apk.sh`).
7. Merge a `master` con árbol idéntico verificado.
8. Release público con APK + md5.
9. Actualizar `NOTES.md` y `RESUME.md`.
10. Solo entonces, siguiente ola.

## 6. REGLAS DE CALIDAD Y SEGURIDAD

- Sandbox/seguridad no negociable: cada capacidad declarada en `mod.toml`; peligrosas (`engine_hooks`, `raw_shaders`) exigen consentimiento explícito; nada de acceso directo a OS/GPU/red desde mods.
- No borrar releases/APKs previos (rollback).
- Sin compilar en el teléfono: todo en Codespace/CI.
- Parada limpia cada 2-3 horas: commits, push, actualizar `RESUME.md`.
- Auditor automático (`tmux auditor`) vigila cada 45 s: rama correcta, árbol no sucio en master, CI verde, no stubs, no secretos, agente no idle. Reporta en `~/auditor/`.
- Watchdog (`tmux watchdog`) mantiene vivo al agente principal.
- Tests de contrato en CI con mods de ejemplo (sin juego por defecto, Adenda 4).

## 7. HORAS DEL CODESPACE (datos reales, GitHub Free, máquina 2-core)

- Cuota mensual: 120 core-hours = **~60 horas de máquina al mes**.
- Usado este mes: 27,92 core-hours (~14 horas de máquina).
- Quedan del mes: unos **46 horas** de esta máquina.
- Esta sesión: empezó **2026-12-20 09:55 UTC**, máximo 12 horas de vida → se detiene automáticamente alrededor de las **21:55 UTC de hoy**. Desde ahora (12:05 UTC) quedan **aproximadamente 9-10 horas** en esta sesión.
- Idle timeout: 30 min por defecto, pero `keepalive` y `watchdog` activos impiden parada por inactividad.

**Recomendación:** cada 2-3 horas hacer parada limpia (commits, push, `RESUME.md` actualizado) para no perder nada si se detiene la sesión.

## 8. PASOS AL REGRESAR (al reconectar al Codespace)

```
gh codespace ssh -c urban-rotary-phone-xrq6qrrxrpxr2vrwj
cd /workspaces/luanti
tmux ls                     # verificar que opencode, auditor, watchdog, par-* siguen vivos
~/auditor/estado.txt        # snapshot del auditor
~/auditor/alertas.txt       # alertas detectadas
git status                  # estado de la rama
git log --oneline -5        # últimos commits
```

Luego:
1. Revisar si los workers `par-lshader`, `par-lsecure`, `par-lpkg` terminaron y pushearon sus ramas `wip/par-*` con CI verde.
2. Si no terminaron, seguir esperando o lanzar workers adicionales (`laudio`, `lassets`, `modapi`, `evolve`).
3. El agente principal continúa en `A3 mergeado a master` con la Capa visual 2 (texturas, modelos, partículas, UI avanzada, cámaras, render de entidades).
4. Al cerrar A3 + capas visuales: CI verde, Gate 2, Gate 1, merge a master (árbol idéntico), release APK final + md5, actualizar NOTES/RESUME.

## 9. ARCHIVOS CLAVE EN LA NUBE

- `/workspaces/luanti` — repo principal, rama `master (A3 mergeado)`.
- `/workspaces/par/lshader`, `/workspaces/par/lsecure`, `/workspaces/par/lpkg` — worktrees de workers paralelos.
- `~/directiva_total.txt` — directiva completa con ADENDAS 1-4.
- `~/PLAN_PODER_TOTAL.md` — checklist vivo de capacidades para "poder total" de mods.
- `~/auditor/` — estado, alertas, veredictos IA del auditor automático.
- `~/workers/` — prompts y resúmenes de workers paralelos.
- `~/start-opencode.sh`, `~/watchdog-opencode.sh`, `~/prompt_continuar.txt`, `~/msg_reintentar.txt` — arranque y vigilancia del agente.
- `~/.git-credentials-pat` y `~/.config/gh/hosts.yml` — PAT `ghp_` para `gh` (usar `env -u GITHUB_TOKEN GH_TOKEN=<PAT>`).
