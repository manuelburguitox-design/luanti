//! Serialización bulk de [`MapBlock`]: [`MapBlock::serialize_bulk`] y
//! [`MapBlock::deserialize_bulk`].
//!
//! Este módulo va separado de `block.rs` porque la serialización de cable es
//! un tema cohesionado y distinto de la estructura en memoria del bloque;
//! upstream hace lo mismo (estructura en `src/mapblock.h`, serialización de
//! nodos en `src/mapnode.cpp`). Los métodos son un `impl MapBlock` definido
//! aquí (Rust permite impls inherent en cualquier módulo del mismo crate),
//! así que quedan disponibles directamente en cualquier [`MapBlock`].
//!
//! # Formato bulk
//!
//! Espeja `MapNode::serializeBulk` / `MapNode::deSerializeBulk` de upstream
//! (`src/mapnode.cpp`, `luanti-org/luanti`, rama master): los 4096 nodos se
//! escriben como tres secciones consecutivas, iterando los nodos en el orden
//! de índice `(z * 16 + y) * 16 + x` (orden lineal de `MapBlock::data`):
//!
//! 1. **Contenidos**: `param0` de cada nodo como entero big-endian,
//!    `content_width` bytes cada uno.
//! 2. **param1**: `param1` de cada nodo como entero big-endian,
//!    `params_width` bytes cada uno.
//! 3. **param2**: `param2` de cada nodo como entero big-endian,
//!    `params_width` bytes cada uno.
//!
//! Longitud total: `4096 * (content_width + 2 * params_width)` bytes.
//!
//! El endián es big-endian, verificado en `writeU16`/`readU16` de
//! `src/util/serialize.h`: el byte más significativo va primero
//! (`data[0] = (i >> 8) & 0xFF; data[1] = i & 0xFF`). Las secciones de un
//! solo byte (`writeU8`/`readU8`) no tienen endián.
//!
//! # Correspondencia con el formato de cable upstream
//!
//! - `MapNode::serializeBulk` exige `content_width == 2` y
//!   `params_width == 2` (sanity checks), escribe `param0` con `writeU16`
//!   (2 bytes) y `param1`/`param2` cada uno con `writeU8` (1 byte); su
//!   buffer mide `nodecount * (content_width + params_width)` bytes.
//! - `MapNode::deSerializeBulk` acepta `content_width` 1 o 2 y exige
//!   `params_width == 2`, leyendo `param1`/`param2` cada uno con `readU8`.
//! - `MapBlock::serialize` (`src/mapblock.cpp`) serializa los bloques de red
//!   (`TOCLIENT_BLOCKDATA`) con `content_width = 2` y `params_width = 2`.
//!
//! Es decir: el formato de cable de Luanti (contenido de 2 bytes + 1 byte por
//! param = 16384 bytes por bloque) equivale exactamente a
//! [`MapBlock::serialize_bulk`] con `content_width = 2` y `params_width = 1`.
//! Aquí `params_width` es el ancho *por param* (el `params_width = 2` de
//! upstream es el total de los dos params) y se aceptan 1 o 2 para mantener
//! la API simétrica y configurable, como pide la fase 2 de `NOTES.md`.
//!
//! # Diferencias con upstream (documentadas)
//!
//! - El `deSerializeBulk` upstream aplica una transformación legacy cuando
//!   `content_width == 1`: si el `param0` en el cable es mayor que `0x7F`,
//!   le incorpora el nibble alto de `param2` (contenido de 12 bits) y
//!   recorta `param2` a su nibble bajo. Esta implementación NO reproduce
//!   ese truco: un contenido que excede `content_width` es un error
//!   ([`Error::BulkValueTooWide`]).
//! - La optimización de monobloques de upstream (`is_mono_block`) no está
//!   implementada en este crate; el formato bulk siempre escribe los 4096
//!   nodos.

use lcore::MAP_BLOCK_AREA;

use crate::block::{MapBlock, MapNode};
use crate::error::{Error, Result};

/// Número de nodos por bloque (4096).
const NODE_COUNT: usize = MAP_BLOCK_AREA as usize;

/// Ancho mínimo válido de una sección bulk (1 byte).
const MIN_WIDTH: u8 = 1;

/// Ancho máximo válido de una sección bulk (2 bytes).
///
/// `param0` es `u16` y `param1`/`param2` son `u8`, así que anchos mayores de
/// 2 bytes no tienen sentido; upstream además rechaza `content_width` fuera
/// de 1..=2 (`MapNode::deSerializeBulk`, `src/mapnode.cpp`).
const MAX_WIDTH: u8 = 2;

/// Valida los anchos del formato bulk: ambos deben estar en `1..=2`.
///
/// El ancho 0 (ningún ancho) o mayor que 2 (más de lo que tipos como
/// [`MapNode`] necesitan) son error ([`Error::InvalidBulkWidth`]).
fn validate_widths(content_width: u8, params_width: u8) -> Result<()> {
    let valid = (MIN_WIDTH..=MAX_WIDTH).contains(&content_width)
        && (MIN_WIDTH..=MAX_WIDTH).contains(&params_width);
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidBulkWidth {
            content_width,
            params_width,
        })
    }
}

/// ¿Cabe `value` como entero sin signo big-endian en `width` bytes?
fn fits_width(value: u32, width: usize) -> bool {
    match width {
        0 => false,
        1 => value <= u8::MAX as u32,
        2 => value <= u16::MAX as u32,
        _ => true,
    }
}

/// Escribe `value` como entero big-endian en `dest` (1..=2 bytes).
///
/// Quien llama debe garantizar que `dest.len()` sea 1 o 2 y que `value` quepa
/// en ese ancho ([`fits_width`]). El byte más significativo va primero, como
/// `writeU16` en `src/util/serialize.h`.
fn write_be(dest: &mut [u8], value: u32) {
    let width = dest.len();
    for (i, byte) in dest.iter_mut().enumerate() {
        let shift = 8 * (width - 1 - i);
        *byte = (value >> shift) as u8;
    }
}

/// Lee un entero big-endian de `src` (1..=2 bytes).
///
/// Inverso de [`write_be`]: el byte más significativo va primero, como
/// `readU16` en `src/util/serialize.h`.
fn read_be(src: &[u8]) -> u16 {
    let mut value = 0u16;
    for &byte in src {
        value = (value << 8) | u16::from(byte);
    }
    value
}

impl MapBlock {
    /// Serializa el bloque al formato bulk de cable.
    ///
    /// El formato, su endián y su correspondencia con upstream están
    /// documentados en el módulo [`crate::serialization`]; resumen: tres
    /// secciones consecutivas (contenidos de los 4096 nodos, `param1` de
    /// todos, `param2` de todos), enteros big-endian y longitud total
    /// `4096 * (content_width + 2 * params_width)` bytes.
    ///
    /// Los anchos deben estar en `1..=2`; el formato de cable de Luanti para
    /// `TOCLIENT_BLOCKDATA` (contenido de 2 bytes + 1 byte por param)
    /// corresponde a `serialize_bulk(2, 1)`.
    ///
    /// # Errors
    ///
    /// Devuelve:
    ///
    /// - [`Error::InvalidBulkWidth`]: si `content_width` o `params_width` es
    ///   0 o mayor que 2.
    /// - [`Error::BulkValueTooWide`]: si el contenido (`param0`) de algún
    ///   nodo excede `content_width` bytes (solo posible con
    ///   `content_width = 1` y `param0 > 255`); upstream resuelve ese caso
    ///   con un truco legacy de 12 bits que este crate no reproduce (ver la
    ///   documentación del módulo).
    ///
    /// # Example
    ///
    /// ```
    /// use lcore::V3S;
    /// use lmap::{MapBlock, MapNode};
    ///
    /// let mut block = MapBlock::new();
    /// block
    ///     .set_node(
    ///         V3S::new(1, 2, 3),
    ///         MapNode {
    ///             param0: 300,
    ///             param1: 0x3c,
    ///             param2: 200,
    ///         },
    ///     )
    ///     .unwrap();
    ///
    /// // Formato de cable de Luanti: contenido de 2 bytes + 1 byte por param.
    /// let bytes = block.serialize_bulk(2, 1).unwrap();
    /// assert_eq!(bytes.len(), 4096 * (2 + 2 * 1));
    ///
    /// let mut decoded = MapBlock::new();
    /// decoded.deserialize_bulk(&bytes, 2, 1).unwrap();
    /// let node = decoded.get_node(V3S::new(1, 2, 3)).unwrap();
    /// assert_eq!(node.param0, 300);
    /// assert_eq!(node.param1, 0x3c);
    /// assert_eq!(node.param2, 200);
    /// ```
    pub fn serialize_bulk(&self, content_width: u8, params_width: u8) -> Result<Vec<u8>> {
        validate_widths(content_width, params_width)?;
        let cw = usize::from(content_width);
        let pw = usize::from(params_width);
        let mut out = vec![0u8; NODE_COUNT * (cw + 2 * pw)];

        // Sección 1: contenidos de todos los nodos (param0, big-endian), en
        // el orden de índice (z * 16 + y) * 16 + x, como serializeBulk
        // upstream recorre data[] linealmente.
        for (i, node) in self.nodes().iter().enumerate() {
            let value = u32::from(node.param0);
            if !fits_width(value, cw) {
                return Err(Error::BulkValueTooWide {
                    node: i,
                    field: "content",
                    width: content_width,
                    value,
                });
            }
            write_be(&mut out[i * cw..(i + 1) * cw], value);
        }

        // Sección 2: param1 de todos los nodos. param1 es u8 y siempre cabe
        // en cualquier ancho válido (1..=2).
        let param1_start = NODE_COUNT * cw;
        for (i, node) in self.nodes().iter().enumerate() {
            write_be(
                &mut out[param1_start + i * pw..param1_start + (i + 1) * pw],
                u32::from(node.param1),
            );
        }

        // Sección 3: param2 de todos los nodos.
        let param2_start = param1_start + NODE_COUNT * pw;
        for (i, node) in self.nodes().iter().enumerate() {
            write_be(
                &mut out[param2_start + i * pw..param2_start + (i + 1) * pw],
                u32::from(node.param2),
            );
        }

        Ok(out)
    }

    /// Deserializa el formato bulk de cable hacia el bloque.
    ///
    /// **Garantía de atomicidad**: si el método devuelve error, el bloque
    /// queda exactamente como estaba. La implementación decodifica los 4096
    /// nodos en un buffer temporal y los aplica al bloque solo cuando todos
    /// se han decodificado sin error.
    ///
    /// # Errors
    ///
    /// Devuelve:
    ///
    /// - [`Error::InvalidBulkWidth`]: si `content_width` o `params_width` es
    ///   0 o mayor que 2.
    /// - [`Error::InvalidBulkLength`]: si `bytes` no mide exactamente
    ///   `4096 * (content_width + 2 * params_width)` bytes (datos truncados
    ///   o sobrantes).
    /// - [`Error::BulkValueTooWide`]: si el `param1` o `param2` de algún nodo
    ///   excede el valor que cabe en un `u8` (solo posible con
    ///   `params_width = 2`, donde el byte alto debe ser cero). El contenido
    ///   (`param0`) se decodifica como `u16` y siempre cabe.
    pub fn deserialize_bulk(
        &mut self,
        bytes: &[u8],
        content_width: u8,
        params_width: u8,
    ) -> Result<()> {
        validate_widths(content_width, params_width)?;
        let cw = usize::from(content_width);
        let pw = usize::from(params_width);
        let expected = NODE_COUNT * (cw + 2 * pw);
        if bytes.len() != expected {
            return Err(Error::InvalidBulkLength {
                expected,
                got: bytes.len(),
            });
        }

        // Decodificar en un buffer temporal: si algún valor excede el ancho
        // configurado, se devuelve error antes de tocar el bloque
        // (atomicidad: un fallo no deja el bloque a medias).
        let param1_start = NODE_COUNT * cw;
        let param2_start = param1_start + NODE_COUNT * pw;
        let contents = &bytes[..param1_start];
        let param1s = &bytes[param1_start..param2_start];
        let param2s = &bytes[param2_start..];

        let mut decoded = Vec::with_capacity(NODE_COUNT);
        for (i, ((content, p1), p2)) in contents
            .chunks_exact(cw)
            .zip(param1s.chunks_exact(pw))
            .zip(param2s.chunks_exact(pw))
            .enumerate()
        {
            let param0 = read_be(content);
            let raw_param1 = read_be(p1);
            let raw_param2 = read_be(p2);
            if raw_param1 > u8::MAX as u16 {
                return Err(Error::BulkValueTooWide {
                    node: i,
                    field: "param1",
                    width: params_width,
                    value: u32::from(raw_param1),
                });
            }
            if raw_param2 > u8::MAX as u16 {
                return Err(Error::BulkValueTooWide {
                    node: i,
                    field: "param2",
                    width: params_width,
                    value: u32::from(raw_param2),
                });
            }
            decoded.push(MapNode {
                param0,
                param1: raw_param1 as u8,
                param2: raw_param2 as u8,
            });
        }

        // Los 4096 nodos se decodificaron correctamente: aplicarlos de una
        // sola vez.
        self.replace_nodes(decoded);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lcore::V3S;

    /// Posición local del nodo con índice `i` en el orden
    /// `(z * 16 + y) * 16 + x`.
    fn pos_of(i: usize) -> V3S {
        V3S::new((i % 16) as i16, ((i / 16) % 16) as i16, (i / 256) as i16)
    }

    /// Bloque con valores deterministas y variados: `content(i)` da el
    /// contenido del nodo `i` (debe caber en el ancho que se pruebe);
    /// `param1`/`param2` ciclan entre valores borde y mixtos.
    fn sample_block(content: impl Fn(usize) -> u16) -> MapBlock {
        let mut block = MapBlock::new();
        for i in 0..NODE_COUNT {
            let node = MapNode {
                param0: content(i),
                param1: [0u8, 1, 127, 255, 0x3c][i % 5],
                param2: [0u8, 2, 64, 255, 200][i % 5],
            };
            block.set_node(pos_of(i), node).unwrap();
        }
        block
    }

    #[test]
    fn round_trip_content2_params1() {
        // Contenidos que cubren todo el rango u16, incluido el borde
        // 255/256 (ancho de contenido) y el máximo.
        let block = sample_block(|i| [0u16, 1, 127, 255, 256, 1000, 32767, 65535][i % 8]);
        let bytes = block.serialize_bulk(2, 1).unwrap();
        // Formato de cable de Luanti para TOCLIENT_BLOCKDATA: 16384 bytes.
        assert_eq!(bytes.len(), 16384);

        let mut decoded = MapBlock::new();
        decoded.deserialize_bulk(&bytes, 2, 1).unwrap();
        // Preservación exacta de param0/param1/param2 en los 4096 nodos.
        assert_eq!(decoded.nodes(), block.nodes());
        for i in [0, 1, 7, 4095] {
            assert_eq!(
                decoded.get_node(pos_of(i)).unwrap(),
                block.get_node(pos_of(i)).unwrap()
            );
        }
    }

    #[test]
    fn round_trip_content1_params1() {
        let block = sample_block(|i| (i % 251) as u16);
        let bytes = block.serialize_bulk(1, 1).unwrap();
        assert_eq!(bytes.len(), 4096 * 3);

        let mut decoded = MapBlock::new();
        decoded.deserialize_bulk(&bytes, 1, 1).unwrap();
        assert_eq!(decoded.nodes(), block.nodes());
    }

    #[test]
    fn round_trip_content2_params2() {
        // i <= 4095, así que i * 7 + 3 <= 28668 no desborda u16.
        let block = sample_block(|i| i as u16 * 7 + 3);
        let bytes = block.serialize_bulk(2, 2).unwrap();
        assert_eq!(bytes.len(), 4096 * 6);

        // Secciones param1/param2: enteros u16 big-endian con byte alto cero
        // (param1 y param2 son u8).
        let param1_start = 4096 * 2;
        for i in 0..4096 {
            assert_eq!(bytes[param1_start + i * 2], 0);
        }

        let mut decoded = MapBlock::new();
        decoded.deserialize_bulk(&bytes, 2, 2).unwrap();
        assert_eq!(decoded.nodes(), block.nodes());
    }

    #[test]
    fn layout_sections_and_endianness() {
        // Nodo 0: param0 = 0x0102, param1 = 0xaa, param2 = 0xbb.
        // Nodo 4095: param0 = 0xff00, param1 = 0x01, param2 = 0x02.
        let mut block = MapBlock::new();
        block
            .set_node(
                V3S::ZERO,
                MapNode {
                    param0: 0x0102,
                    param1: 0xaa,
                    param2: 0xbb,
                },
            )
            .unwrap();
        block
            .set_node(
                V3S::new(15, 15, 15),
                MapNode {
                    param0: 0xff00,
                    param1: 0x01,
                    param2: 0x02,
                },
            )
            .unwrap();

        let bytes = block.serialize_bulk(2, 1).unwrap();
        assert_eq!(bytes.len(), 16384);

        // Sección 1 (contenidos): nodo i en el offset i * 2, big-endian
        // (byte más significativo primero, como writeU16 upstream).
        assert_eq!(&bytes[0..2], &[0x01, 0x02]); // nodo 0
        assert_eq!(&bytes[2..4], &[0x00, 0x00]); // nodo 1 (ignore)
        assert_eq!(&bytes[8190..8192], &[0xff, 0x00]); // nodo 4095

        // Sección 2 (param1): empieza en 4096 * 2 = 8192.
        assert_eq!(bytes[8192], 0xaa); // nodo 0
        assert_eq!(bytes[8193], 0x00); // nodo 1 (ignore)
        assert_eq!(bytes[12287], 0x01); // nodo 4095

        // Sección 3 (param2): empieza en 12288.
        assert_eq!(bytes[12288], 0xbb); // nodo 0
        assert_eq!(bytes[12289], 0x00); // nodo 1 (ignore)
        assert_eq!(bytes[16383], 0x02); // nodo 4095
    }

    #[test]
    fn bulk_length_formula() {
        let block = MapBlock::new();
        assert_eq!(block.serialize_bulk(1, 1).unwrap().len(), 4096 * 3);
        // (2, 1) es el formato de cable upstream: 4096 * (2 + 2) = 16384.
        assert_eq!(block.serialize_bulk(2, 1).unwrap().len(), 4096 * 4);
        assert_eq!(block.serialize_bulk(1, 2).unwrap().len(), 4096 * 5);
        assert_eq!(block.serialize_bulk(2, 2).unwrap().len(), 4096 * 6);
    }

    #[test]
    fn truncated_or_extended_length_fails() {
        let block = sample_block(|i| (i % 251) as u16);
        let bytes = block.serialize_bulk(1, 1).unwrap();
        let expected = bytes.len();

        let mut decoded = MapBlock::new();

        // Truncado (un byte corto).
        match decoded.deserialize_bulk(&bytes[..expected - 1], 1, 1) {
            Err(Error::InvalidBulkLength { expected: e, got }) => {
                assert_eq!(e, expected);
                assert_eq!(got, expected - 1);
            }
            other => panic!("expected InvalidBulkLength, got {other:?}"),
        }

        // Vacío.
        assert!(matches!(
            decoded.deserialize_bulk(&[], 1, 1),
            Err(Error::InvalidBulkLength { .. })
        ));

        // Datos sobrantes (un byte extra).
        let mut extended = bytes.clone();
        extended.push(0);
        assert!(matches!(
            decoded.deserialize_bulk(&extended, 1, 1),
            Err(Error::InvalidBulkLength { .. })
        ));

        // El bloque queda intacto tras los fallos.
        assert!(decoded.nodes().iter().all(|n| *n == MapNode::IGNORE));
    }

    #[test]
    fn param_too_wide_for_width_fails() {
        // Con params_width = 2, un param cuyo byte alto no es cero no cabe
        // en un u8.
        let block = sample_block(|i| (i % 251) as u16);

        let mut bytes = block.serialize_bulk(2, 2).unwrap();
        // Corromper el param1 del nodo 0: byte alto 0x01 → valor >= 256.
        bytes[4096 * 2] = 0x01;
        let mut decoded = MapBlock::new();
        match decoded.deserialize_bulk(&bytes, 2, 2) {
            Err(Error::BulkValueTooWide {
                node,
                field,
                width,
                value,
            }) => {
                assert_eq!(node, 0);
                assert_eq!(field, "param1");
                assert_eq!(width, 2);
                assert!(value > 255);
            }
            other => panic!("expected BulkValueTooWide, got {other:?}"),
        }
        assert!(decoded.nodes().iter().all(|n| *n == MapNode::IGNORE));

        // Igual para param2.
        let mut bytes2 = block.serialize_bulk(2, 2).unwrap();
        bytes2[4096 * 4] = 0x01; // byte alto del param2 del nodo 0
        match decoded.deserialize_bulk(&bytes2, 2, 2) {
            Err(Error::BulkValueTooWide { node, field, .. }) => {
                assert_eq!(node, 0);
                assert_eq!(field, "param2");
            }
            other => panic!("expected BulkValueTooWide, got {other:?}"),
        }
        assert!(decoded.nodes().iter().all(|n| *n == MapNode::IGNORE));
    }

    #[test]
    fn content_too_wide_for_width_fails_on_serialize() {
        let mut block = MapBlock::new();
        // param0 = 300 no cabe en content_width = 1.
        block
            .set_node(
                V3S::new(2, 3, 4),
                MapNode {
                    param0: 300,
                    param1: 0,
                    param2: 0,
                },
            )
            .unwrap();
        match block.serialize_bulk(1, 1) {
            Err(Error::BulkValueTooWide {
                node,
                field,
                width,
                value,
            }) => {
                assert_eq!(node, MapBlock::node_index(V3S::new(2, 3, 4)).unwrap());
                assert_eq!(field, "content");
                assert_eq!(width, 1);
                assert_eq!(value, 300);
            }
            other => panic!("expected BulkValueTooWide, got {other:?}"),
        }

        // param0 = 255 sí cabe en content_width = 1...
        block
            .set_node(
                V3S::new(2, 3, 4),
                MapNode {
                    param0: 255,
                    param1: 0,
                    param2: 0,
                },
            )
            .unwrap();
        assert!(block.serialize_bulk(1, 1).is_ok());
        // ...y 300 cabe en content_width = 2.
        block
            .set_node(
                V3S::new(2, 3, 4),
                MapNode {
                    param0: 300,
                    param1: 0,
                    param2: 0,
                },
            )
            .unwrap();
        assert!(block.serialize_bulk(2, 1).is_ok());
    }

    #[test]
    fn invalid_widths_fail() {
        let block = MapBlock::new();
        // 0 (ningún ancho) y > 2 (más de lo que tipos como MapNode
        // necesitan) son inválidos; la validación de anchos ocurre antes
        // que la de longitud (por eso funciona con &[]).
        for (cw, pw) in [(0, 1), (1, 0), (0, 0), (3, 1), (1, 3), (255, 2)] {
            assert!(
                matches!(
                    block.serialize_bulk(cw, pw),
                    Err(Error::InvalidBulkWidth { .. })
                ),
                "serialize_bulk({cw}, {pw}) debería fallar"
            );
            let mut decoded = MapBlock::new();
            assert!(
                matches!(
                    decoded.deserialize_bulk(&[], cw, pw),
                    Err(Error::InvalidBulkWidth { .. })
                ),
                "deserialize_bulk(_, {cw}, {pw}) debería fallar"
            );
        }
        // El error lleva ambos anchos.
        match block.serialize_bulk(0, 2) {
            Err(Error::InvalidBulkWidth {
                content_width,
                params_width,
            }) => {
                assert_eq!(content_width, 0);
                assert_eq!(params_width, 2);
            }
            other => panic!("expected InvalidBulkWidth, got {other:?}"),
        }
    }

    #[test]
    fn failed_deserialize_leaves_block_untouched() {
        let mut block = sample_block(|i| (i % 251) as u16);
        let original = block.clone();
        let valid = block.serialize_bulk(1, 1).unwrap();

        // Entrada truncada.
        assert!(block
            .deserialize_bulk(&valid[..valid.len() - 1], 1, 1)
            .is_err());
        assert_eq!(block.nodes(), original.nodes());

        // Entrada con un valor demasiado grande para el ancho (cw=1, pw=2:
        // el param1 del nodo 0 empieza en 4096; byte alto 0x01 → valor >= 256).
        let mut corrupted = block.serialize_bulk(1, 2).unwrap();
        corrupted[4096] = 0x01;
        assert!(block.deserialize_bulk(&corrupted, 1, 2).is_err());
        assert_eq!(block.nodes(), original.nodes());
    }

    #[test]
    fn deserialize_replaces_existing_content() {
        let mut target = MapBlock::new();
        target
            .set_node(
                V3S::new(1, 1, 1),
                MapNode {
                    param0: 9,
                    param1: 9,
                    param2: 9,
                },
            )
            .unwrap();
        let source = sample_block(|i| (i % 251) as u16);
        let bytes = source.serialize_bulk(1, 1).unwrap();
        target.deserialize_bulk(&bytes, 1, 1).unwrap();
        assert_eq!(target.nodes(), source.nodes());
    }

    #[test]
    fn be_helpers_round_trip() {
        // Verificación directa de los helpers big-endian (orden de
        // writeU16/readU16 en src/util/serialize.h).
        let mut buf = [0u8; 2];
        write_be(&mut buf, 0x1234);
        assert_eq!(buf, [0x12, 0x34]);
        assert_eq!(read_be(&buf), 0x1234);

        let mut buf1 = [0u8; 1];
        write_be(&mut buf1, 0xff);
        assert_eq!(buf1, [0xff]);
        assert_eq!(read_be(&buf1), 0xff);

        assert!(fits_width(255, 1));
        assert!(!fits_width(256, 1));
        assert!(fits_width(65535, 2));
        assert!(!fits_width(65536, 2));
        assert!(!fits_width(1, 0));
    }
}
