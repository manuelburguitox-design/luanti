# PLAN ORDENADO — Luanti→Rust (una sola numeración)

> Lista unificada y en orden. Los nombres viejos van entre paréntesis para
> comparar con los documentos del repo.
> Última actualización: 2026-12-21 (Fase 10 cerrada y publicada; Fase 11 en curso).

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

---

## AHORA MISMO ESTAMOS AQUÍ

| # | Fase | Qué falta |
|---|---|---|
| 11 | Conectar shaders, tienda y login seguro (rama `wip/fase-11-shaders`) | **Shaders (capa 3): en curso** — post-proceso cableado de punta a punta (`lshader` → `lrender` → comando `set_postprocess_effect` en `lmods` con capacidad `raw_shaders` gated por consentimiento → `landroid` lo aplica al renderer); falta pasar CI/gates y merge. **Tienda (`lpkg`) y login seguro (`lsecure` SRP-6a+TLS): pendientes** — las bases existen desde la ola A3, falta enchufarlas de verdad a `landroid`/`lserver`. |

---

## LO QUE SIGUE, EN ORDEN

| # | Fase | Qué se hará |
|---|---|---|
| 12 | Pulido final | Controles, HUD y colores (pulido 7b). |
| 13 | Mundo completo para mods | Metadata e inventarios por nodo, callbacks de nodo, protección/dueño, clima y chunks (ola A4 de la tabla). |
| 14 | Ítems, herramientas y máquinas | Ítems, armaduras, comida, recetas, hornos, máquinas, líquidos y drops (ola A5). |
| 15 | Audio | Sonidos 2D/3D, música y ambiente en Android (ola A9). |
| 16 | Rendimiento + APK final + evolución segura | Optimización máxima, benchmarks en CI, `api_version`, tests de contrato con mods, migraciones/backups del guardado y rollback (ola A11). |

---

## En una sola frase

**1 → 10 ya están hechas · ahora vamos por la 11 (shaders capa 3 en curso; tienda `lpkg` y login `lsecure` pendientes) · después 12 → 16, y al final de la 16 sale el APK final.**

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
