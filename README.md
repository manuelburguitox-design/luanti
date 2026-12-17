# Luanti — motor en Rust (en migración)

Repositorio fork de [Luanti](https://github.com/luanti-org/luanti) en vías de
reescribir su motor en Rust.

[![CI](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml/badge.svg)](https://github.com/manuelburguitox-design/luanti/actions/workflows/ci.yml)

> **Estado: fases 1-3 completas.** El motor C++ original fue eliminado de la
> raíz (ver [`NOTES.md`](NOTES.md)); el código original vive upstream y en el
> historial de este fork. El motor en Rust ya tiene mapa de voxels,
> protocolo de red, servidor dedicado con generación de mundo **paralela
> multihilo** (rayon, todos los núcleos), node timers e iluminación solar.
> Cliente/renderizador: fase 4.

## Estructura

| Crate | Rol |
|---|---|
| [`crates/lcore`](crates/lcore) | Tipos fundamentales: coordenadas (V3S/V3F), NodeId, errores |
| `crates/lmap` | Mapa de voxels: MapBlocks esparcidos (16³), registro de contenidos |
| `crates/lnet` | Protocolo de red: framing y mensajes (ids verificados contra upstream) |
| `crates/lworldgen` | Generación de mundo: terreno determinista por semilla (noise fBm), paralela con rayon |
| `crates/llight` | Luz solar paralela: máscara de iluminación por bloque (rayon) |
| `crates/lserver` | Servidor dedicado: TCP + async (tokio), compuerta de versión, streaming paralelo de bloques, node timers e iluminación solar |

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

## Contribuir

Lee [`NOTES.md`](NOTES.md) (bitácora y decisiones de la migración) y
[`AGENTS.md`](AGENTS.md) (contrato de trabajo y filtros de calidad).

## Licencia

LGPL-2.1-or-later, heredada del proyecto original. Ver `LICENSE.txt` y
`COPYING.LESSER`.