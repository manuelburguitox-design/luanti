# Luanti — motor en Rust (en migración)

Repositorio fork de [Luanti](https://github.com/luanti-org/luanti) en vías de
reescribir su motor en Rust.

[![CI](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml/badge.svg)](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml)

> **Estado: fases 1-5 completas.** El motor C++ original fue eliminado de
> la raíz (ver [`NOTES.md`](NOTES.md)); el código original vive upstream y
> en el historial de este fork. El motor en Rust ya tiene mapa de voxels,
> protocolo de red, servidor dedicado con generación de mundo **paralela
> multihilo** (rayon, todos los núcleos), node timers, cliente headless y
> **API de mods sandboxed en Luau** (cola de comandos, capacidades por mod,
> hot reload, puerta a WASM). **Fase 5:** sistema de ajustes (`luanti.toml`,
> **toda funcionalidad nueva es opt-in**), iluminación completa, chat por
> cable y persistencia del mapa — todas gateadas por configuración.
> Renderizador GPU: fase 6.

## Estructura

| Crate | Rol |
|---|---|
| [`crates/lcore`](crates/lcore) | Tipos fundamentales: coordenadas (V3S/V3F), NodeId, errores |
| `crates/lmap` | Mapa de voxels: MapBlocks esparcidos (16³), registro de contenidos |
| `crates/lnet` | Protocolo de red: framing y mensajes (ids verificados contra upstream) |
| `crates/lworldgen` | Generación de mundo: terreno determinista por semilla (noise fBm), paralela con rayon |
| `crates/llight` | Luz solar paralela: máscara de iluminación por bloque (rayon) |
| `crates/lserver` | Servidor dedicado: TCP + async (tokio), compuerta de versión, streaming paralelo de bloques, node timers, iluminación solar e integración de mods |
| `crates/lclient` | Cliente headless: handshake completo, mundo local, edición de nodos |
| `crates/lmods` | API de mods sandboxed: runtime Luau, cola de comandos, capacidades, hot reload |
| `crates/lsettings` | Sistema de ajustes (`luanti.toml`): toda funcionalidad nueva es opt-in |
| `crates/lpersist` | Persistencia del mapa: un archivo por bloque (magic LRS1 + bulk), escritura atómica |

`doc/` conserva la documentación original de Luanti como referencia de diseño
para la reescritura (en especial `doc/protocol.txt`).

## Compilar y probar

Requiere Rust estable (cargo):

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

El CI (GitHub Actions) ejecuta los mismos chequeos en cada push.

### Ejecutar el servidor dedicado

```sh
cargo run -p lserver
```

Escucha en `127.0.0.1:30000` (puerto de Luanti) por defecto. Los logs se
controlan con `RUST_LOG`, p. ej. `RUST_LOG=info cargo run -p lserver`.
Ctrl-C apaga el servidor de forma graciosa.

### Mods

Los mods viven en `mods/<nombre>/`: un `mod.toml` (manifiesto con
capacidades) y scripts Luau. El servidor los carga al arrancar (config
`mods_dir`, por defecto `mods/`) y los **recarga en caliente** al cambiar
sus archivos. Los scripts solo dan órdenes (`host.command`/`host.query`);
Rust las valida (capacidades) y ejecuta — los mods no acceden a disco ni
red del dispositivo. Ver `mods/example/` y la sección `lmods` de
`NOTES.md`.

### Configuración

El servidor lee `luanti.toml` al arrancar (archivo ausente o malformado →
defaults; el arranque nunca falla). Copia `luanti.example.toml` y ajusta:
**toda funcionalidad nueva viene apagada por defecto** (política del
proyecto — ver `lsettings` en `NOTES.md`): iluminación completa, chat por
cable y persistencia del mapa son opt-in.

## Contribuir

Lee [`NOTES.md`](NOTES.md) (bitácora y decisiones de la migración) y
[`AGENTS.md`](AGENTS.md) (contrato de trabajo y filtros de calidad).

## Licencia

LGPL-2.1-or-later, heredada del proyecto original. Ver `LICENSE.txt` y
`COPYING.LESSER`.