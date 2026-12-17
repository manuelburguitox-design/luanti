//! Streaming del área de spawn (fase 2).
//!
//! Tras un handshake aceptado, el servidor genera los bloques del área de
//! spawn con `lworldgen` (terreno determinista por semilla) y se los envía
//! al cliente con `TOCLIENT_BLOCKDATA`, cuyo campo `data` es la
//! serialización bulk del bloque ([`lmap::MapBlock::serialize_bulk`]). El
//! mundo es compartido entre conexiones: los bloques que ya existen en el
//! mapa se reutilizan en vez de regenerarse (la generación es
//! determinista, así que dos conexiones concurrentes que pelean por el
//! mismo bloque obtienen el mismo contenido).
//!
//! # Orden determinista
//!
//! Las columnas `(bx, bz)` con `|bx|, |bz| <= gen_radius` se recorren en
//! orden lexicográfico por `(bx, bz)` (bx principal, ambas ascendentes);
//! dentro de cada columna, los bloques van desde `by = 0` hasta el bloque
//! que contiene `surface_height(bx * 16, bz * 16)`, con `by` ascendente.
//! Ver [`spawn_column_positions`] y [`column_blocks`].
//!
//! # Tamaño de los frames
//!
//! Con [`BULK_CONTENT_WIDTH`] = 2 y [`BULK_PARAMS_WIDTH`] = 1, el bulk de
//! un bloque ocupa `4096 * 2 + 4096 * 1 + 4096 * 1 = 16384` bytes (16
//! KiB); el frame completo (payload bincode + cabecera `u16` de comando +
//! prefijo de longitud `u16` del [`crate::framing`]) queda muy por debajo
//! del tope de 65535 bytes del framing.

use std::sync::{Arc, RwLock};

use lcore::{Error, Result, MAP_BLOCK_SIZE, V3S};
use lmap::MapBlock;
use lnet::{encode_frame, ToClientBlockData, TOCLIENT_BLOCKDATA};
use lworldgen::TerrainGenerator;
use tokio::io::AsyncWrite;
use tracing::{debug, info};

use crate::framing;
use crate::server::{lock_map, read_block, write_block, Inner};

/// Ancho de contenido (bytes por nodo) para `serialize_bulk`/
/// `deserialize_bulk` al transferir bloques.
pub const BULK_CONTENT_WIDTH: u8 = 2;

/// Ancho de params (bytes por param) para `serialize_bulk`/
/// `deserialize_bulk` al transferir bloques.
///
/// Con [`BULK_CONTENT_WIDTH`] da 16 KiB por bloque (ver la documentación
/// del módulo), que cabe en el tope `u16` del framing.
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
/// canónica del orden: [`stream_spawn_area`] la recorre con envío async
/// por columna y [`spawn_columns`] la materializa para tests.
///
/// Con `radius = 0` el iterador está vacío: el contrato de
/// [`ServerConfig::gen_radius`] define `0` como "sin streaming", así que
/// el área de spawn de radio 0 se considera vacía.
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
/// Materializa la lista; sólo se usa en tests e inspección (el streaming
/// real itera sin materializar).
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
/// Desde `by = 0` hasta el bloque que contiene la altura de superficie en
/// la esquina de la columna (`bx * 16`, `bz * 16`), según
/// [`TerrainGenerator::surface_height`] y [`top_block_index`].
pub fn column_blocks(gen: &TerrainGenerator, bx: i16, bz: i16) -> Vec<V3S> {
    let step = i32::from(MAP_BLOCK_SIZE);
    let surface = gen.surface_height(i32::from(bx) * step, i32::from(bz) * step);
    let top = top_block_index(surface);
    (0..=top).map(|by| V3S::new(bx, by, bz)).collect()
}

/// Devuelve el bloque en `pos`, generándolo e insertándolo si no existe.
///
/// Idempotente: el mundo es compartido entre conexiones, así que un bloque
/// que ya existe en el mapa se reutiliza tal cual (aunque haya sido
/// modificado). Si dos conexiones crean el mismo bloque a la vez, ambas
/// generan el mismo contenido determinista y el relleno ocurre bajo el
/// `RwLock` de escritura del bloque: los lectores concurrentes esperan a
/// que el relleno termine y nunca observan un bloque a medio generar.
///
/// La generación ocurre fuera del lock estructural del [`lmap::Map`]
/// (trabajo de CPU) para no bloquear a las demás conexiones.
pub fn ensure_block(inner: &Inner, pos: V3S) -> Arc<RwLock<MapBlock>> {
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
    // Generación fuera del lock estructural (CPU); contenido determinista.
    let generated = inner.gen.generate_block(pos);
    // Relleno bajo el lock de escritura del bloque: los lectores
    // concurrentes esperan hasta que termine.
    *write_block(&block) = generated;
    block
}

/// Envía los bloques del área de spawn a `writer` en orden determinista.
///
/// Con `gen_radius = 0` no envía nada (contrato de
/// [`ServerConfig::gen_radius`]: 0 = sin streaming).
///
/// Recorre las columnas `(bx, bz)` con `|bx|, |bz| <= gen_radius` en el
/// orden canónico de [`spawn_column_positions`] (lexicográfico, sin
/// materializar la lista); para cada columna, genera o reutiliza los
/// bloques desde `by = 0` hasta la superficie con [`column_blocks`] y
/// envía cada uno con `TOCLIENT_BLOCKDATA`, cuyo `data` es
/// [`lmap::MapBlock::serialize_bulk`] con [`BULK_CONTENT_WIDTH`] y
/// [`BULK_PARAMS_WIDTH`]. El llamador garantiza que el `TOCLIENT_HELLO`
/// ya se envió antes de llamar a esta función.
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
    let mut sent = 0usize;
    // Orden canónico (bx exterior, bz interior, ambos ascendentes); por
    // columna, bloques con by ascendente. El bucle permite el `.await`
    // del envío y no materializa las columnas.
    for (bx, bz) in spawn_column_positions(inner.config.gen_radius) {
        for pos in column_blocks(&inner.gen, bx, bz) {
            let block = ensure_block(inner, pos);
            let data = {
                let guard = read_block(&block);
                // Con anchos 2/1 el bulk mide 16 KiB; el único error
                // posible es un ancho inválido (bug de programación, no de
                // datos): se convierte a error de protocolo.
                guard
                    .serialize_bulk(BULK_CONTENT_WIDTH, BULK_PARAMS_WIDTH)
                    .map_err(|err| {
                        Error::Protocol(format!("cannot serialize block {pos}: {err}"))
                    })?
            };
            debug!(pos = %pos, len = data.len(), "enviando bloque");
            let message = ToClientBlockData { pos, data };
            let frame = encode_frame(TOCLIENT_BLOCKDATA, &message)?;
            framing::write_frame(writer, &frame).await?;
            sent += 1;
        }
    }
    info!(blocks = sent, "área de spawn enviada");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;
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

    #[test]
    fn ensure_block_is_idempotent_and_shared() {
        let inner = test_inner();
        let pos = V3S::new(1, 0, -2);
        let first = ensure_block(&inner, pos);
        let second = ensure_block(&inner, pos);
        assert!(Arc::ptr_eq(&first, &second), "debe reutilizarse el bloque");
        assert_eq!(lock_map(&inner.map).block_count(), 1);

        // El contenido coincide con la salida determinista del generador.
        let expected = inner.gen.generate_block(pos);
        assert_eq!(read_block(&first).nodes(), expected.nodes());
    }

    #[test]
    fn ensure_block_reuses_existing_modifications() {
        let inner = test_inner();
        let pos = V3S::new(0, 0, 0);
        let block = ensure_block(&inner, pos);
        {
            let mut guard = write_block(&block);
            guard
                .set_node(V3S::ZERO, MapNode::new(NodeId(9)))
                .expect("coordenada local válida");
        }
        // Una segunda llamada reutiliza el bloque modificado (no lo
        // regenera: el mundo es compartido entre conexiones).
        let again = ensure_block(&inner, pos);
        assert!(Arc::ptr_eq(&block, &again));
        assert_eq!(
            read_block(&again)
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
        // ascendente), empezando por (-1, 0, -1).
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
}
