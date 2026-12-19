//! Streaming del área de spawn (fase 2; paralelo en fase 3).
//!
//! Tras un handshake totalmente aceptado (`TOSERVER_INIT` → compuerta de
//! versión → `TOCLIENT_HELLO` → `TOCLIENT_AUTH_ACCEPT` → `TOSERVER_INIT2`,
//! ver [`crate::server`]), el servidor genera los bloques del área de spawn
//! **en paralelo** con [`lworldgen::TerrainGenerator::generate_blocks_parallel`]
//! (rayon, todos los núcleos lógicos del dispositivo) en vez de la
//! generación secuencial bloque por bloque de la fase 2, y se los envía al
//! cliente con `TOCLIENT_BLOCKDATA`, cuyo campo `data` es la serialización
//! bulk del bloque ([`lmap::MapBlock::serialize_bulk`]). El mundo es
//! compartido entre conexiones: los bloques que ya existen en el mapa se
//! reutilizan en vez de regenerarse (la generación es determinista, así que
//! dos conexiones concurrentes que pelean por el mismo bloque obtienen el
//! mismo contenido).
//!
//! # Orden determinista (canónico)
//!
//! Las columnas `(bx, bz)` con `|bx|, |bz| <= gen_radius` se recorren en
//! orden lexicográfico por `(bx, bz)` (bx principal, ambas ascendentes);
//! dentro de cada columna, los bloques van desde `by = 0` hasta el bloque
//! que contiene `surface_height(bx * 16, bz * 16)`, con `by` ascendente.
//! Ver [`spawn_column_positions`], [`column_blocks`] y [`spawn_positions`].
//! El lote paralelo conserva el orden de entrada (`result[i]` ↔
//! `positions[i]`, garantizado por rayon para iteradores indexados), así que
//! el orden de envío es idéntico al canónico.
//!
//! # Lote paralelo y costo de memoria
//!
//! [`generate_spawn_blocks`] materializa el lote completo antes de insertarlo
//! (el pool de rayon necesita la lista de posiciones y devuelve los bloques
//! generados): el pico de memoria del lote es
//!
//! ```text
//! (2r + 1)² columnas × bloques por columna × 16 KiB por MapBlock
//! ```
//!
//! (≈ `4r² × bloques/columna × 16 KiB`; un [`MapBlock`] son 4096 nodos × 4
//! bytes = 16 KiB, el mismo tamaño del bulk). En el modelo de terreno de
//! `lworldgen` las alturas están en 24..=56, así que el bloque tope de una
//! columna es `by ∈ {1, 2, 3}` (2..=4 bloques por columna) y el lote cabe en
//! `≈ 4r² × 4 × 16 KiB`. Para el radio por defecto (2) son ≤ 100 bloques
//! ≈ **1.6 MiB** de pico, más lo que retenga el [`lmap::Map`] a largo plazo
//! (los bloques viven en el mapa compartido). Con `gen_radius = 0` el lote
//! está vacío (0 = sin streaming, contrato de
//! [`crate::ServerConfig::gen_radius`]).
//!
//! # Iluminación (fase 3)
//!
//! Tras la inserción del lote se calcula la luz solar de cada bloque con
//! `llight` (paralelo entre bloques, mismo pool de rayon) y se guarda
//! lateralmente en [`crate::Inner::sunlight`] (ver [`crate::lighting`]). El
//! formato de cable NO cambia: la iluminación aún no se manda al cliente.
//!
//! # Iluminación completa (fase 5, gate `lighting.enabled`)
//!
//! Con [`ServerConfig::lighting_enabled`](crate::ServerConfig::lighting_enabled)
//! activo, los bloques recién generados del lote reciben
//! [`llight::propagate_light`] (paralelo entre bloques, mismo pool de
//! rayon) ANTES de serializarse/difundirse: la luz diurna viaja en `param1`
//! del bulk de `TOCLIENT_BLOCKDATA`. Los bloques reutilizados conservan su
//! `param1` (idempotencia documentada en `llight`). Con el flag apagado
//! (default, política opt-in) `param1` queda intacto (0 en bloques nuevos):
//! comportamiento idéntico al de las fases 3-4.
//!
//! # Tamaño de los frames
//!
//! Con [`BULK_CONTENT_WIDTH`] = 2 y [`BULK_PARAMS_WIDTH`] = 1, el bulk de un
//! bloque ocupa `4096 * 2 + 4096 * 1 + 4096 * 1 = 16384` bytes (16 KiB); el
//! frame completo (payload bincode + cabecera `u16` de comando + prefijo de
//! longitud `u16` del [`crate::framing`]) queda muy por debajo del tope de
//! 65535 bytes del framing.
//!
//! # Bloqueo de la tarea
//!
//! La generación paralela bloquea la tarea actual mientras rayon trabaja
//! (mismo carácter que la generación secuencial de la fase 2, pero ~6× más
//! rápida en 8 núcleos lógicos; el trabajo pesado ocurre en el pool de
//! rayon, no en los hilos de tokio).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use rayon::prelude::*;

use lcore::{Error, Result, MAP_BLOCK_SIZE, V3S};
use lmap::MapBlock;
use lnet::{encode_frame, ToClientBlockData, TOCLIENT_BLOCKDATA};
use lworldgen::TerrainGenerator;
use tokio::io::AsyncWrite;
use tracing::{debug, info};

use crate::framing;
use crate::lighting;
use crate::server::{lock_map, read_block, write_block, Inner};

/// Ancho de contenido (bytes por nodo) para `serialize_bulk`/
/// `deserialize_bulk` al transferir bloques.
pub const BULK_CONTENT_WIDTH: u8 = 2;

/// Ancho de params (bytes por param) para `serialize_bulk`/`deserialize_bulk`
/// al transferir bloques.
///
/// Con [`BULK_CONTENT_WIDTH`] da 16 KiB por bloque (ver la documentación del
/// módulo), que cabe en el tope `u16` del framing.
pub const BULK_PARAMS_WIDTH: u8 = 1;

/// Limita el radio de streaming a un rango cuyo cast a `i16` no desborde.
///
/// Las coordenadas de bloque son `i16` ([`lcore::V3S`]); un `gen_radius`
/// mayor que [`i16::MAX`] se recorta a ese valor (las coordenadas fuera de
/// `i16` no existen en el mapa).
pub fn clamp_radius(radius: u16) -> i32 {
    i32::from(radius).min(i32::from(i16::MAX))
}

/// Posiciones de columna del área de spawn en orden determinista.
///
/// Iterador (no materializa la lista, así que un radio grande no reserva
/// memoria proporcional a `radius²`) sobre las columnas `(bx, bz)` con
/// `|bx|, |bz| <= clamp_radius(radius)`, en orden lexicográfico: `bx`
/// principal (ascendente) y `bz` secundario (ascendente). Es la fuente
/// canónica del orden: [`spawn_positions`] la materializa (con los bloques de
/// cada columna) para el lote paralelo y [`stream_spawn_area`] la recorre a
/// través de aquélla.
///
/// Con `radius = 0` el iterador está vacío: el contrato de
/// [`crate::ServerConfig::gen_radius`] define `0` como "sin streaming", así
/// que el área de spawn de radio 0 se considera vacía.
pub fn spawn_column_positions(radius: u16) -> Box<dyn Iterator<Item = (i16, i16)> + Send> {
    if radius == 0 {
        // 0 = sin streaming (contrato de ServerConfig::gen_radius).
        return Box::new(std::iter::empty());
    }
    let r = clamp_radius(radius);
    Box::new((-r..=r).flat_map(move |bx| {
        // El radio ya está acotado a i16::MAX, así que el cast es seguro.
        (-r..=r).map(move |bz| (bx as i16, bz as i16))
    }))
}

/// Columnas del área de spawn, en orden determinista (ver
/// [`spawn_column_positions`]).
///
/// Materializa la lista; sólo se usa en tests e inspección (el streaming real
/// itera el lote de [`generate_spawn_blocks`], que necesita la lista de
/// posiciones para el paralelismo).
#[cfg(test)]
pub fn spawn_columns(radius: u16) -> Vec<(i16, i16)> {
    spawn_column_positions(radius).collect()
}

/// Índice del bloque que contiene la altura de mundo `surface_height`.
///
/// Los bloques miden [`MAP_BLOCK_SIZE`] (16) nodos de alto; el bloque que
/// contiene la altura `h` es `floor(h / 16)` (`div_euclid` es la división
/// entera con redondeo hacia menos infinito, correcto también para `h`
/// negativa). Una superficie negativa se limita a `0` para que siempre se
/// envíe al menos la capa de bedrock (`by = 0`).
pub fn top_block_index(surface_height: i16) -> i16 {
    surface_height.div_euclid(MAP_BLOCK_SIZE).max(0)
}

/// Bloques de la columna `(bx, bz)`, con `by` ascendente.
///
/// Desde `by = 0` hasta el bloque que contiene la altura de superficie en la
/// esquina de la columna (`bx * 16`, `bz * 16`), según
/// [`TerrainGenerator::surface_height`] y [`top_block_index`].
pub fn column_blocks(gen: &TerrainGenerator, bx: i16, bz: i16) -> Vec<V3S> {
    let step = i32::from(MAP_BLOCK_SIZE);
    let surface = gen.surface_height(i32::from(bx) * step, i32::from(bz) * step);
    let top = top_block_index(surface);
    (0..=top).map(|by| V3S::new(bx, by, bz)).collect()
}

/// Posiciones de bloque del área de spawn en orden canónico (materializado).
///
/// [`spawn_column_positions`] (columnas lexicográficas) expandido con los
/// [`column_blocks`] de cada columna (`by` ascendente desde 0 hasta la
/// superficie). Es la lista de trabajo del lote paralelo
/// ([`generate_spawn_blocks`]) y el orden en que [`stream_spawn_area`] envía
/// los `TOCLIENT_BLOCKDATA`.
pub fn spawn_positions(radius: u16, gen: &TerrainGenerator) -> Vec<V3S> {
    spawn_column_positions(radius)
        .flat_map(|(bx, bz)| column_blocks(gen, bx, bz))
        .collect()
}

/// Inserta un bloque generado en el mapa de forma idempotente.
///
/// Doble comprobación bajo el lock estructural: si otra conexión creó el
/// bloque entre medias, se reutiliza el existente (el contenido generativo es
/// determinista, así que ambos coinciden). El relleno del bloque nuevo ocurre
/// bajo el `RwLock` de escritura: los lectores concurrentes esperan a que
/// termine.
///
/// Subset documentado (igual que en la fase 2): entre la creación del bloque
/// vacío y el relleno, un lector concurrente podría observar el bloque a medio
/// generar; dentro de una misma conexión el streaming lee los bloques sólo
/// después de insertar el lote completo.
fn insert_generated_block(inner: &Inner, pos: V3S, generated: MapBlock) -> Arc<RwLock<MapBlock>> {
    // Camino rápido: el bloque ya existe (lock estructural de sólo lectura).
    {
        let map = lock_map(&inner.map);
        if let Ok(block) = map.get_block(pos) {
            return block;
        }
    }
    // Creación bajo el lock estructural, con segunda comprobación dentro
    // del lock (otra conexión pudo crearlo entre medias).
    let block = {
        let mut map = lock_map(&inner.map);
        if let Ok(block) = map.get_block(pos) {
            return block;
        }
        map.get_or_create_block(pos)
    };
    // Relleno bajo el lock de escritura del bloque: los lectores
    // concurrentes esperan hasta que termine.
    *write_block(&block) = generated;
    block
}

/// Genera el área de spawn en **paralelo** (rayon) y la inserta de forma
/// idempotente en el mapa compartido.
///
/// Devuelve los pares `(pos, bloque)` en el orden canónico de
/// [`spawn_positions`]. Fases:
///
/// 1. **(barata, lock estructural)** ¿qué bloques ya existen? Los existentes
///    se reutilizan tal cual (el mundo es compartido entre conexiones).
/// 2. **(cara, paralela)** [`TerrainGenerator::generate_blocks_parallel`]
///    genera los faltantes con rayon — fuera del lock estructural— y
///    conserva el orden de entrada: `generated[i]` ↔ `missing[i]`.
/// 3. **(barata)** inserción idempotente con doble comprobación
///    ([`insert_generated_block`]); si una conexión concurrente creó el
///    bloque entre las fases 1 y 3, se reutiliza el suyo (contenido
///    determinista idéntico).
/// 4. **(fase 3)** luz solar lateral de los bloques del lote
///    ([`crate::lighting::compute_sunlight_for_batch`], paralelo entre
///    bloques).
///
/// Con `gen_radius = 0` devuelve un `Vec` vacío (sin streaming). El costo de
/// memoria del lote está documentado en la cabecera del módulo.
///
/// Sustituye al `ensure_block` secuencial de la fase 2 (bloque por bloque);
/// la semántica de idempotencia y reutilización de modificaciones es la
/// misma (testeada más abajo).
pub(crate) fn generate_spawn_blocks(inner: &Inner) -> Vec<(V3S, Arc<RwLock<MapBlock>>)> {
    // Orden canónico materializado: el lote paralelo necesita la lista
    // completa de posiciones (radio por defecto 2 → ≤ 100 bloques).
    let positions = spawn_positions(inner.config.gen_radius, &inner.gen);
    if positions.is_empty() {
        return Vec::new();
    }

    // Fase 1: bloques ya existentes (lock estructural de sólo lectura).
    let existing: Vec<Option<Arc<RwLock<MapBlock>>>> = {
        let map = lock_map(&inner.map);
        positions
            .iter()
            .map(|&pos| map.get_block(pos).ok())
            .collect()
    };
    let missing: Vec<V3S> = positions
        .iter()
        .zip(&existing)
        .filter(|(_, slot)| slot.is_none())
        .map(|(&pos, _)| pos)
        .collect();

    // Fase 2: generación paralela con rayon FUERA del lock estructural.
    // `generate_blocks_parallel` preserva el orden de entrada.
    let generated = inner.gen.generate_blocks_parallel(&missing);

    // Fase 3: inserción idempotente en el orden canónico.
    let mut result: Vec<(V3S, Arc<RwLock<MapBlock>>)> = Vec::with_capacity(positions.len());
    let mut fresh: Vec<Arc<RwLock<MapBlock>>> = Vec::new();
    let mut generated_iter = generated.into_iter();
    for (&pos, slot) in positions.iter().zip(&existing) {
        let block = match slot {
            Some(block) => block.clone(),
            None => {
                // El lote tiene exactamente un bloque por posición faltante,
                // en el mismo orden (`missing`). Si por un bug de lógica el
                // iterador se agotara, se genera suelto: nunca pánico.
                let generated = generated_iter
                    .next()
                    .unwrap_or_else(|| inner.gen.generate_block(pos));
                let block = insert_generated_block(inner, pos, generated);
                fresh.push(Arc::clone(&block));
                block
            }
        };
        result.push((pos, block));
    }

    // Fase 3.25 (ola A2b): hooks `on_generate` de los mods. Se despachan
    // ANTES de iluminar y de enviar bloques: los scripts pueden encolar
    // `SetNode` (con capacidad `node_edit`) para decorar el mundo, y esas
    // ediciones se aplican al mapa compartido antes del streaming. El ack
    // garantiza el orden; si el hilo de mods no está arrancado o tarda más
    // del tope, se sigue con los bloques generados (el arranque jamás se
    // bloquea por un mod).
    if !missing.is_empty() {
        let guard = inner
            .mod_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(tx) = guard.as_ref() {
            let (ack_tx, ack_rx) = std::sync::mpsc::channel();
            if let Err(err) = tx.send(crate::mods::ModTask::Generate {
                positions: missing.clone(),
                ack: ack_tx,
            }) {
                debug!(%err, "no se pudieron despachar los hooks de generación");
            } else if ack_rx.recv_timeout(Duration::from_secs(5)).is_err() {
                debug!("timeout esperando los hooks de generación; se streaminga sin decorar");
            }
        }
    }

    // Fase 3.5 (gate lighting.enabled, fase 5): iluminación completa de los
    // bloques recién insertados — [`llight::propagate_light`] escribe la luz
    // diurna en `param1` (sol + emisores + propagación lateral) ANTES de
    // serialize_bulk/difundir (la fase 4 de abajo y el envío de
    // [`stream_spawn_area`] ya leen bloques iluminados). Paralelo ENTRE
    // bloques sobre el mismo pool de rayon que el resto del lote; los
    // bloques reutilizados (existentes) NO se retocan: su `param1` ya viene
    // de su generación o edición previas (propagate_light es idempotente,
    // así que una carrera de dos conexiones generando el mismo bloque es
    // inofensiva). Con el flag apagado (default) `param1` no se toca:
    // comportamiento de las fases 3-4.
    if inner.config.lighting_enabled && !fresh.is_empty() {
        fresh.par_iter().for_each(|block| {
            let mut guard = write_block(block);
            llight::propagate_light(&mut guard, &inner.contents);
        });
    }

    // Fase 4: luz solar lateral (fase 3; paralelo entre bloques).
    lighting::compute_sunlight_for_batch(inner, &result);

    result
}

/// Envía los bloques del área de spawn a `writer` en orden determinista.
///
/// Con `gen_radius = 0` no envía nada (contrato de
/// [`crate::ServerConfig::gen_radius`]: 0 = sin streaming).
///
/// Genera el lote completo en paralelo ([`generate_spawn_blocks`]: rayon +
/// inserción idempotente + luz solar) y recorre sus `(pos, bloque)` en el
/// orden canónico (columnas `(bx, bz)` lexicográficas, `by` ascendente desde
/// 0 hasta la superficie), enviando cada uno con `TOCLIENT_BLOCKDATA`, cuyo
/// `data` es [`lmap::MapBlock::serialize_bulk`] con [`BULK_CONTENT_WIDTH`] y
/// [`BULK_PARAMS_WIDTH`]. El llamador garantiza que el handshake completo
/// (`TOCLIENT_HELLO` + `TOCLIENT_AUTH_ACCEPT` + `TOSERVER_INIT2`) ya ocurrió
/// antes de llamar a esta función.
///
/// # Errors
///
/// Propaga los errores de E/S (p. ej. el cliente se desconecta a media
/// transferencia) y los de codificación del frame; el llamador cierra la
/// conexión. Nunca hace pánico.
pub async fn stream_spawn_area<W>(writer: &mut W, inner: &Inner) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    // Lote paralelo (rayon) + inserción idempotente + luz solar.
    let blocks = generate_spawn_blocks(inner);
    let mut sent = 0usize;
    for (pos, block) in &blocks {
        let data = {
            let guard = read_block(block);
            // Con anchos 2/1 el bulk mide 16 KiB; el único error posible es
            // un ancho inválido (bug de programación, no de datos): se
            // convierte a error de protocolo.
            guard
                .serialize_bulk(BULK_CONTENT_WIDTH, BULK_PARAMS_WIDTH)
                .map_err(|err| Error::Protocol(format!("cannot serialize block {pos}: {err}")))?
        };
        debug!(pos = %pos, len = data.len(), "enviando bloque");
        let message = ToClientBlockData { pos: *pos, data };
        let frame = encode_frame(TOCLIENT_BLOCKDATA, &message)?;
        framing::write_frame(writer, &frame).await?;
        sent += 1;
    }
    info!(blocks = sent, "área de spawn enviada");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
    use crate::server::lock_sunlight;
    use lcore::NodeId;
    use lmap::MapNode;
    use tokio::io::{duplex, AsyncReadExt, DuplexStream};

    /// `Inner` de prueba: configuración mínima con streaming activado.
    fn test_inner() -> Inner {
        Inner::new(ServerConfig::with_port(0).with_gen_radius(1))
    }

    /// Lee todos los frames de `reader` hasta EOF y devuelve sus
    /// posiciones de bloque en el orden recibido.
    async fn drained_positions(mut reader: DuplexStream) -> Vec<V3S> {
        use lnet::{decode_frame, decode_message};
        let mut positions = Vec::new();
        loop {
            let frame = match crate::framing::read_frame(&mut reader).await {
                Ok(frame) => frame,
                // EOF: el writer se descartó, el streaming terminó.
                Err(_) => break,
            };
            let (cmd, payload) = decode_frame(&frame).expect("frame malformado");
            assert_eq!(cmd, TOCLIENT_BLOCKDATA);
            let message: ToClientBlockData = decode_message(&payload).expect("payload");
            positions.push(message.pos);
        }
        positions
    }

    #[test]
    fn clamp_radius_caps_at_i16_max() {
        assert_eq!(clamp_radius(0), 0);
        assert_eq!(clamp_radius(2), 2);
        assert_eq!(clamp_radius(i16::MAX as u16), i32::from(i16::MAX));
        // Un radius u16 grande se recorta: el cast a i16 no desborda.
        assert_eq!(clamp_radius(u16::MAX), i32::from(i16::MAX));
    }

    #[test]
    fn columns_are_lexicographic() {
        // Radio 0 = sin streaming (contrato de ServerConfig::gen_radius).
        assert_eq!(spawn_columns(0), Vec::<(i16, i16)>::new());
        assert_eq!(
            spawn_columns(1),
            vec![
                (-1, -1),
                (-1, 0),
                (-1, 1),
                (0, -1),
                (0, 0),
                (0, 1),
                (1, -1),
                (1, 0),
                (1, 1),
            ]
        );
    }

    #[test]
    fn column_order_puts_bx_first() {
        // bx principal: las 10 columnas con bx = -2 y bx = -1 (5 cada una)
        // vienen antes que la primera columna con bx = 0.
        let columns = spawn_columns(2);
        assert_eq!(columns.len(), 25);
        let first_bx_change = columns
            .iter()
            .position(|&(bx, _)| bx == 0)
            .expect("debe existir bx = 0");
        assert_eq!(first_bx_change, 10);
        assert_eq!(columns[0], (-2, -2));
        assert_eq!(columns[9], (-1, 2));
        assert_eq!(columns[10], (0, -2));
        assert_eq!(columns[24], (2, 2));
    }

    #[test]
    fn top_block_index_floors_and_clamps() {
        assert_eq!(top_block_index(0), 0);
        assert_eq!(top_block_index(15), 0);
        assert_eq!(top_block_index(16), 1);
        assert_eq!(top_block_index(31), 1);
        assert_eq!(top_block_index(32), 2);
        assert_eq!(top_block_index(35), 2);
        // Superficie negativa: se limita a 0 (la capa de bedrock siempre
        // se envía; ver la documentación de top_block_index).
        assert_eq!(top_block_index(-1), 0);
        assert_eq!(top_block_index(-16), 0);
        assert_eq!(top_block_index(i16::MAX), 2047);
    }

    #[test]
    fn column_blocks_start_at_zero_and_ascend() {
        let inner = test_inner();
        let blocks = column_blocks(&inner.gen, 0, 0);
        assert!(!blocks.is_empty(), "toda columna tiene al menos by = 0");
        assert_eq!(blocks[0], V3S::new(0, 0, 0));
        for pair in blocks.windows(2) {
            assert_eq!(pair[1].y, pair[0].y + 1, "by debe ser ascendente");
        }
        let surface = inner.gen.surface_height(0, 0);
        assert_eq!(
            *blocks.last().expect("no vacío"),
            V3S::new(0, top_block_index(surface), 0)
        );
    }

    /// `spawn_positions` materializa el orden canónico: columnas
    /// lexicográficas y, dentro de cada una, `by` ascendente; con radio 0
    /// está vacío (sin streaming).
    #[test]
    fn spawn_positions_follows_canonical_order() {
        let inner = test_inner();
        assert!(spawn_positions(0, &inner.gen).is_empty());

        let positions = spawn_positions(1, &inner.gen);
        let expected: Vec<V3S> = spawn_columns(1)
            .into_iter()
            .flat_map(|(bx, bz)| column_blocks(&inner.gen, bx, bz))
            .collect();
        assert_eq!(positions, expected);
        assert_eq!(
            positions[0],
            V3S::new(-1, 0, -1),
            "primera: bx=-1, bz=-1, by=0"
        );
        // Columnas no decrecientes en (bx, bz) y by ascendente dentro de
        // cada columna: se recorre comprobando ambas invariantes.
        let mut prev_col = (i16::MIN, i16::MIN);
        for &pos in &positions {
            let col = (pos.x, pos.z);
            assert!(col >= prev_col, "columnas deben ser no decrecientes");
            if col != prev_col {
                assert_eq!(pos.y, 0, "cada columna empieza en by = 0");
                prev_col = col;
            }
        }
    }

    /// Idempotencia del lote paralelo: dos llamadas devuelven los mismos
    /// `Arc` por posición (bloques reutilizados, no regenerados), el mapa no
    /// crece en la segunda y el contenido coincide con la generación
    /// determinista de `lworldgen`.
    #[test]
    fn generate_spawn_blocks_is_idempotent_and_shared() {
        let inner = test_inner();
        let first = generate_spawn_blocks(&inner);
        assert!(!first.is_empty());
        let count = lock_map(&inner.map).block_count();
        assert_eq!(count, first.len(), "un bloque del lote por posición");

        let second = generate_spawn_blocks(&inner);
        assert_eq!(second.len(), first.len());
        for ((p1, b1), (p2, b2)) in first.iter().zip(&second) {
            assert_eq!(p1, p2, "el orden canónico se conserva entre llamadas");
            assert!(
                Arc::ptr_eq(b1, b2),
                "la segunda llamada debe reutilizar los bloques"
            );
        }
        assert_eq!(lock_map(&inner.map).block_count(), count);

        // El contenido coincide con la salida determinista del generador
        // (el lote paralelo == generación secuencial, nodo a nodo).
        for &(pos, ref block) in &first {
            let expected = inner.gen.generate_block(pos);
            assert_eq!(read_block(block).nodes(), expected.nodes());
        }
    }

    /// El lote reutiliza bloques modificados externamente (el mundo es
    /// compartido: no pisa modificaciones de otras conexiones).
    #[test]
    fn generate_spawn_blocks_reuses_existing_modifications() {
        let inner = test_inner();
        let blocks = generate_spawn_blocks(&inner);
        let pos = V3S::ZERO;
        let block = blocks
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, b)| Arc::clone(b))
            .expect("el lote incluye el bloque de spawn (0,0,0)");
        {
            let mut guard = write_block(&block);
            guard
                .set_node(V3S::ZERO, MapNode::new(NodeId(9)))
                .expect("coordenada local válida");
        }
        // Una segunda llamada reutiliza el bloque modificado (no lo
        // regenera: el mundo es compartido entre conexiones).
        let again = generate_spawn_blocks(&inner);
        let reused = again
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, b)| Arc::clone(b))
            .expect("el lote incluye (0,0,0)");
        assert!(Arc::ptr_eq(&block, &reused));
        assert_eq!(
            read_block(&reused)
                .get_node(V3S::ZERO)
                .expect("coordenada local válida")
                .content(),
            NodeId(9)
        );
    }

    #[tokio::test]
    async fn stream_with_radius_zero_sends_nothing() {
        let inner = Inner::new(ServerConfig::with_port(0).with_gen_radius(0));
        let (mut writer, mut reader) = duplex(1024);
        stream_spawn_area(&mut writer, &inner)
            .await
            .expect("stream Ok");
        drop(writer);
        let mut buf = [0u8; 16];
        // EOF inmediato: sin frames (0 = sin streaming, contrato).
        assert_eq!(reader.read(&mut buf).await.expect("lectura"), 0);
    }

    #[tokio::test]
    async fn stream_order_matches_spawn_columns() {
        // Con radio 1, las posiciones enviadas deben ser exactamente las
        // de las columnas deterministas (bx exterior, bz interior, by
        // ascendente), empezando por (-1, 0, -1). El lote paralelo conserva
        // el orden de entrada, así que el orden de envío es el canónico.
        let inner = test_inner();
        let expected: Vec<V3S> = spawn_columns(1)
            .into_iter()
            .flat_map(|(bx, bz)| column_blocks(&inner.gen, bx, bz))
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(expected[0], V3S::new(-1, 0, -1));

        // El streaming corre en su propia tarea y el drenaje en la del
        // test: así el buffer duplex puede ser pequeño sin deadlock
        // (el lector consume mientras el writer produce).
        let (mut writer, reader) = duplex(4096);
        let streaming = tokio::spawn(async move {
            stream_spawn_area(&mut writer, &inner)
                .await
                .expect("stream Ok");
        });
        let received = drained_positions(reader).await;
        streaming.await.expect("la tarea no debe paniquear");
        assert_eq!(received, expected);
    }

    /// Iluminación del área de spawn (fase 3), aserciones estables según el
    /// modelo de `lworldgen` (cualquier semilla):
    ///
    /// * El bloque `by = 0` de cada columna cubre `wy` 0..=15: bedrock
    ///   (`wy <= 3`) o stone (con `h >= 24`). Ambos son opacos según
    ///   [`llight::is_opaque_from_contents`]; la ola A2a talla cuevas en la
    ///   piedra, así que el barrido solar puede iluminar el aire de una
    ///   cueva, pero NUNCA un nodo sólido (eso es lo que se verifica).
    /// * En el bloque tope de cada columna, el nodo justo encima de la
    ///   superficie de la esquina (`wy = h + 1`, local `y = h % 16 + 1`) es
    ///   aire (columna seca) o agua (columna baja; en el subset de `llight`
    ///   el agua no es `solid` ⇒ no opaca) ⇒ recibe luz solar. Sólo falla
    ///   cuando la superficie cae justo en el techo del bloque
    ///   (`h % 16 == 15`), caso que se salta aquí.
    #[test]
    fn spawn_sunlight_matches_terrain_model() {
        let inner = test_inner();
        let radius = inner.config.gen_radius;
        generate_spawn_blocks(&inner);

        let sunlight = lock_sunlight(&inner.sunlight);
        for (bx, bz) in spawn_columns(radius) {
            // Bloque inferior: bedrock/stone son opacos ⇒ NO pueden recibir
            // sol. La ola A2a talla cuevas en la piedra, así que el bloque ya
            // no es necesariamente todo oscuro: lo que importa es que todo
            // nodo iluminado sea aire de cueva (nunca un sólido).
            let bottom_pos = V3S::new(bx, 0, bz);
            let bottom = sunlight
                .get(&bottom_pos)
                .unwrap_or_else(|| panic!("sin máscara en ({bx}, 0, {bz})"));
            let is_opaque = llight::is_opaque_from_contents(&inner.contents);
            let block = {
                let map = inner
                    .map
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                map.get_block(bottom_pos)
                    .unwrap_or_else(|_| panic!("sin bloque en {bottom_pos}"))
                    .clone()
            };
            let guard = block
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for ly in 0..16 {
                for lz in 0..16 {
                    for lx in 0..16 {
                        if bottom.is_set(lx, ly, lz) {
                            let content = guard
                                .get_node(V3S::new(lx, ly, lz))
                                .expect("coordenada local")
                                .content();
                            assert!(
                                !is_opaque(content),
                                "un nodo sólido de {bottom_pos} recibió sol: {content}"
                            );
                        }
                    }
                }
            }

            // Bloque tope: luz sobre la superficie de la esquina (local (0,0)).
            let h = i32::from(inner.gen.surface_height(
                i32::from(bx) * i32::from(MAP_BLOCK_SIZE),
                i32::from(bz) * i32::from(MAP_BLOCK_SIZE),
            ));
            let top = top_block_index(h as i16);
            let local_surface = h.rem_euclid(i32::from(MAP_BLOCK_SIZE));
            if local_surface < i32::from(MAP_BLOCK_SIZE) - 1 {
                let mask = sunlight
                    .get(&V3S::new(bx, top, bz))
                    .unwrap_or_else(|| panic!("sin máscara en ({bx},{top},{bz})"));
                assert!(
                    mask.is_set(0, local_surface as i16 + 1, 0),
                    "columna ({bx},{bz}) con h={h}: el nodo sobre la superficie debe ver el sol"
                );
            }
        }
        assert_eq!(sunlight.len(), spawn_positions(radius, &inner.gen).len());
    }

    /// Fase 5 (gate `lighting.enabled`): flag ACTIVO → los bloques del
    /// spawn recién generados llevan la luz en `param1`: los nodos expuestos
    /// sobre la superficie del bloque tope de la columna (0,0) tienen
    /// `param1 != 0` (sol → [`llight::LIGHT_MAX`]) y los bloques inferiores
    /// (todo bedrock/piedra, opacos) quedan en 0. Mismas aserciones estables
    /// del modelo de terreno que [`spawn_sunlight_matches_terrain_model`].
    #[test]
    fn lighting_enabled_lights_exposed_spawn_nodes() {
        let inner = Inner::new(
            ServerConfig::with_port(0)
                .with_gen_radius(1)
                .with_lighting_enabled(true),
        );
        let blocks = generate_spawn_blocks(&inner);
        assert!(!blocks.is_empty());

        // Bloques inferiores (by = 0): los sólidos son opacos → param1 = 0.
        // Las cuevas de la ola A2a pueden dejar aire iluminado, pero jamás
        // un nodo sólido con luz.
        let is_opaque = llight::is_opaque_from_contents(&inner.contents);
        for (pos, block) in &blocks {
            if pos.y != 0 {
                continue;
            }
            for node in read_block(block).nodes() {
                if is_opaque(node.content()) {
                    assert_eq!(
                        node.param1,
                        0,
                        "el sólido {} de {pos} debe quedar oscuro",
                        node.content()
                    );
                }
            }
        }

        // Bloque tope de la columna (0,0): el nodo sobre la superficie de la
        // esquina (aire o agua, no opacos) recibe sol → param1 != 0. Se
        // salta el único caso inestable: la superficie justo en el techo del
        // bloque (el nodo de encima viviría en el bloque siguiente).
        let h = i32::from(inner.gen.surface_height(0, 0));
        let top = top_block_index(h as i16);
        let local_surface = h.rem_euclid(i32::from(MAP_BLOCK_SIZE));
        if local_surface < i32::from(MAP_BLOCK_SIZE) - 1 {
            let block = blocks
                .iter()
                .find(|(p, _)| *p == V3S::new(0, top, 0))
                .map(|(_, b)| Arc::clone(b))
                .expect("el lote incluye el bloque tope de la columna (0,0)");
            let guard = read_block(&block);
            let node = guard
                .get_node(V3S::new(0, local_surface as i16 + 1, 0))
                .expect("coordenada local válida");
            if is_opaque(node.content()) {
                // Un árbol de la ola A2a puede ocupar ese nodo con madera/
                // hojas opacas: el bloque debe tener luz en algún otro nodo.
                assert!(
                    guard.nodes().iter().any(|n| n.param1 != 0),
                    "el bloque tope debe tener algún nodo iluminado (h={h})"
                );
            } else {
                assert_ne!(
                    node.param1, 0,
                    "el nodo sobre la superficie de la columna (0,0) debe llevar luz (h={h})"
                );
            }
        }
    }

    /// Fase 5 (gate `lighting.enabled`): flag INACTIVO (default) → los
    /// bloques recién generados conservan `param1` intacto (0):
    /// comportamiento idéntico al de las fases 3-4.
    #[test]
    fn lighting_disabled_keeps_param1_zero() {
        let inner = test_inner(); // gen_radius 1, lighting off (default)
        let blocks = generate_spawn_blocks(&inner);
        assert!(!blocks.is_empty());
        for (pos, block) in &blocks {
            assert!(
                read_block(block).nodes().iter().all(|n| n.param1 == 0),
                "el bloque {pos} con el flag inactivo debe conservar param1 = 0"
            );
        }
    }
}
