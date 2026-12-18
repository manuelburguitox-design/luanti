//! Metadatos de nodos: [`NodeMetadata`].
//!
//! Subset del `NodeMetadata` de Luanti (upstream `src/nodemetadata.h` y
//! `src/metadata.h`, rama master de `luanti-org/luanti`): "stores
//! arbitrary amounts of data for special blocks. Used for furnaces,
//! chests and signs". En la práctica: dueños, infotexts e inventarios
//! serializados como strings ordinarios por posición de nodo.
//!
//! # Semántica upstream (citada)
//!
//! * `SimpleMetadata` (`src/metadata.h`) guarda los campos en un
//!   `StringMap m_stringvars` (`std::map<std::string, std::string>`,
//!   ordenado por clave). El equivalente aquí es un
//!   [`BTreeMap<String, String>`]: mismo tipo de contenedor, mismo
//!   orden determinista por clave.
//! * `NodeMetadataList` (`src/nodemetadata.h`) es un
//!   `std::map<v3s16, NodeMetadata *>` (posición → metadatos). El
//!   registro lateral de [`Map`](crate::Map) replica eso con un
//!   `BTreeMap<V3S, NodeMetadata>`.
//! * Claves típicas: `owner`, `infotext`, `inventory` (el inventario
//!   viaja como string; upstream además tiene un objeto `m_inventory`
//!   dedicado que este subset no reproduce).
//!
//! # Subset documentado (fase 6, ola 1)
//!
//! * Sin objeto `m_inventory`: los inventarios viven como campos string
//!   ordinarios (p. ej. clave `"inventory"`), según el contrato de la
//!   fase 6.
//! * Sin `m_privatevars` (claves privadas de la API Lua): la integración
//!   es de la ola 2.
//! * Aún NO forma parte de la serialización bulk de bloques
//!   ([`crate::serialization`]) ni de la persistencia de `lpersist`:
//!   [`NodeMetadata::to_bytes`] / [`NodeMetadata::from_bytes`] preparan
//!   esa integración (ola 2).
//! * Los valores vacíos se almacenan tal cual. Divergencia de upstream:
//!   allí una clave se borra poniéndola vacía (`IMetadata::removeString`
//!   es `setString(name, "")`, `src/metadata.h`); aquí el borrado es
//!   explícito vía [`Map::remove_metadata`](crate::Map::remove_metadata),
//!   así que [`Map::set_metadata`](crate::Map::set_metadata) con valor
//!   vacío lo guarda.
//! * Las claves vacías se permiten (Luanti lo permite; ni `std::map` ni
//!   [`BTreeMap`] restringen claves).
//!
//! # Formato de serialización (`to_bytes` / `from_bytes`)
//!
//! Espeja `NodeMetadata::serialize` de upstream (`src/nodemetadata.cpp`)
//! sin la bandera de privatidad ni el inventario: un contador de campos
//! seguido de los pares (clave, valor). upstream escribe el contador con
//! `writeU32` y cada string con `serializeString16` /
//! `serializeString32` (`src/util/serialize.h`), enteros big-endian
//! (`writeU16`/`writeU32` = `htobe16`/`htobe32`; verificado en la fase 2
//! de este crate, ver [`crate::serialization`]). Esta implementación usa
//! el mismo endián:
//!
//! ```text
//! count:  u32 big-endian — número de pares (clave, valor)
//! por par, en orden de clave del BTreeMap:
//!   klen:  u16 big-endian — longitud de la clave en bytes
//!   key:   klen bytes (UTF-8)
//!   vlen:  u32 big-endian — longitud del valor en bytes
//!   value: vlen bytes (UTF-8)
//! ```
//!
//! El ejemplo del contrato de la fase 6 sugería longitudes little-endian;
//! esta implementación usa big-endian por consistencia con upstream
//! (`serializeString16`/`serializeString32`) y con el formato bulk del
//! crate. Diferencias con el `deSerialize` upstream:
//!
//! * [`NodeMetadata::from_bytes`] es estricto: bytes sobrantes, claves
//!   duplicadas, UTF-8 inválido o longitudes que excedan el buffer
//!   producen [`Error::InvalidMetadata`] (upstream tolera claves
//!   duplicadas sobrescribiendo el valor anterior).
//! * [`NodeMetadata::to_bytes`] no puede fallar (firma `Vec<u8>` del
//!   contrato): una clave de más de `u16::MAX` bytes o un valor de más
//!   de `u32::MAX` bytes son error de programa (detectado con
//!   `debug_assert` en builds debug); en release la longitud quedaría
//!   truncada (upstream tiene la misma limitación teórica:
//!   `serializeString16` convierte el tamaño a `u16`) y el stream
//!   resultante sería rechazado por `from_bytes` en casi todo caso.
//!
//! # Ejemplo
//!
//! ```
//! use lcore::V3S;
//! use lmap::{Map, NodeMetadata};
//!
//! let map = Map::new();
//! let pos = V3S::new(1, 2, 3);
//! map.set_metadata(pos, "owner", "ana".to_string());
//! map.set_metadata(pos, "infotext", "hogar de ana".to_string());
//! assert_eq!(map.get_metadata(pos, "owner").as_deref(), Some("ana"));
//!
//! // Persistencia (ola 2): serializar la entrada y restaurarla en otro
//! // mapa con los bytes.
//! let bytes = map.metadata(pos).unwrap().to_bytes();
//! let restored = Map::new();
//! restored.set_node_metadata(pos, NodeMetadata::from_bytes(&bytes).unwrap());
//! assert_eq!(
//!     restored.get_metadata(pos, "infotext").as_deref(),
//!     Some("hogar de ana")
//! );
//! ```

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// Tamaño del contador de campos del formato de serialización (u32
/// big-endian).
const COUNT_LEN: usize = 4;

/// Longitud mínima de un par serializado antes de sus strings: `klen`
/// (u16) + `vlen` (u32). [`NodeMetadata::from_bytes`] la usa para
/// rechazar contadores imposibles sin iterar ni asignar de más.
const PAIR_MIN_LEN: usize = 6;

/// Metadatos clave/valor string de una posición de nodo, como el
/// `NodeMetadata` de Luanti (`src/nodemetadata.h` + `src/metadata.h`):
/// dueños, infotexts, inventarios serializados como strings.
///
/// Los campos viven en un [`BTreeMap`] (claves ordenadas), espejando el
/// `StringMap m_stringvars` upstream (`std::map<std::string,
/// std::string>`): la iteración y la serialización son deterministas,
/// independientes del orden de inserción.
///
/// Se permiten claves y valores vacíos (ver la documentación del módulo
/// [`metadata`]). El registro por posición vive en
/// [`Map::set_metadata`](crate::Map::set_metadata) y compañía.
///
/// # Ejemplo
///
/// ```
/// use lmap::NodeMetadata;
///
/// let mut meta = NodeMetadata::new();
/// meta.fields.insert("owner".to_string(), "ana".to_string());
/// meta.fields.insert("infotext".to_string(), "bienvenido".to_string());
///
/// // Round-trip para persistencia (fase 6, ola 2).
/// let bytes = meta.to_bytes();
/// assert_eq!(NodeMetadata::from_bytes(&bytes).unwrap(), meta);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NodeMetadata {
    /// Campos de metadatos, ordenados por clave (orden determinista).
    pub fields: BTreeMap<String, String>,
}

impl NodeMetadata {
    /// Crea metadatos vacíos.
    pub fn new() -> Self {
        Self::default()
    }

    /// ¿No hay ningún campo?
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Número de campos.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Serializa los metadatos al formato de persistencia
    /// (documentado en el módulo [`metadata`]: contador `u32` BE +
    /// pares `klen u16 BE`/clave/`vlen u32` BE/valor, en orden de
    /// clave; espeja `NodeMetadata::serialize` upstream con
    /// `serializeString16`/`serializeString32`).
    ///
    /// Infalible por firma: una clave de más de `u16::MAX` bytes o un
    /// valor de más de `u32::MAX` bytes son error de programa
    /// (`debug_assert` en builds debug; en release la longitud se
    /// truncaría y [`NodeMetadata::from_bytes`] rechazaría el stream).
    pub fn to_bytes(&self) -> Vec<u8> {
        debug_assert!(
            self.fields.len() <= u32::MAX as usize,
            "node metadata: too many fields for a u32 count"
        );
        let mut out = Vec::new();
        out.extend_from_slice(&(self.fields.len() as u32).to_be_bytes());
        for (key, value) in &self.fields {
            // Misma limitación teórica que upstream: serializeString16
            // / serializeString32 convierten el tamaño a u16/u32
            // (src/nodemetadata.cpp + src/util/serialize.h).
            debug_assert!(
                key.len() <= u16::MAX as usize,
                "node metadata: key longer than u16::MAX bytes"
            );
            debug_assert!(
                value.len() <= u32::MAX as usize,
                "node metadata: value longer than u32::MAX bytes"
            );
            out.extend_from_slice(&(key.len() as u16).to_be_bytes());
            out.extend_from_slice(key.as_bytes());
            out.extend_from_slice(&(value.len() as u32).to_be_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        out
    }

    /// Deserializa metadatos desde el formato de persistencia
    /// (inverso de [`NodeMetadata::to_bytes`]).
    ///
    /// Validación estricta: cualquier corruptación produce un error,
    /// nunca un pánico ni una asignación descomunal (los contadores se
    /// rechazan antes de iterar).
    ///
    /// # Errors
    ///
    /// Devuelve [`Error::InvalidMetadata`] si:
    ///
    /// * la entrada mide menos de 4 bytes (falta el contador);
    /// * el contador pide más campos de los que los datos pueden
    ///   contener (cada par necesita al menos 6 bytes);
    /// * alguna longitud (`klen`/`vlen`) excede los bytes restantes;
    /// * alguna clave o valor no es UTF-8 válido;
    /// * hay una clave repetida (upstream la toleraría sobrescribiendo;
    ///   aquí es corruptura, porque `to_bytes` nunca la produce);
    /// * quedan bytes sobrantes después del último par.
    pub fn from_bytes(bytes: &[u8]) -> Result<NodeMetadata> {
        if bytes.len() < COUNT_LEN {
            return Err(Error::InvalidMetadata(format!(
                "missing field count: need at least {COUNT_LEN} bytes, got {}",
                bytes.len()
            )));
        }
        let count = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        let rest = &bytes[COUNT_LEN..];
        // Cada par necesita al menos PAIR_MIN_LEN bytes: rechazar
        // contadores imposibles antes de iterar (evita bucles enormes y
        // asignaciones descomunales con datos maliciosos).
        if count > rest.len() / PAIR_MIN_LEN {
            return Err(Error::InvalidMetadata(format!(
                "truncated metadata: {count} field(s) claimed, only {} byte(s) of data",
                rest.len()
            )));
        }

        let mut fields = BTreeMap::new();
        let mut pos = 0usize;
        for i in 0..count {
            // Longitud de la clave (u16 BE, serializeString16 upstream).
            if rest.len() - pos < 2 {
                return Err(Error::InvalidMetadata(format!(
                    "truncated key length in field {i}"
                )));
            }
            let klen = u16::from_be_bytes([rest[pos], rest[pos + 1]]) as usize;
            pos += 2;
            if rest.len() - pos < klen {
                return Err(Error::InvalidMetadata(format!(
                    "truncated key in field {i}: need {klen} byte(s)"
                )));
            }
            let key = std::str::from_utf8(&rest[pos..pos + klen])
                .map_err(|e| {
                    Error::InvalidMetadata(format!("invalid UTF-8 in key of field {i}: {e}"))
                })?
                .to_string();
            pos += klen;
            // Longitud del valor (u32 BE, serializeString32 upstream).
            if rest.len() - pos < 4 {
                return Err(Error::InvalidMetadata(format!(
                    "truncated value length in field {i}"
                )));
            }
            let vlen = u32::from_be_bytes([rest[pos], rest[pos + 1], rest[pos + 2], rest[pos + 3]])
                as usize;
            pos += 4;
            if rest.len() - pos < vlen {
                return Err(Error::InvalidMetadata(format!(
                    "truncated value in field {i}: need {vlen} byte(s)"
                )));
            }
            let value = std::str::from_utf8(&rest[pos..pos + vlen])
                .map_err(|e| {
                    Error::InvalidMetadata(format!("invalid UTF-8 in value of field {i}: {e}"))
                })?
                .to_string();
            pos += vlen;
            if fields.insert(key, value).is_some() {
                return Err(Error::InvalidMetadata(format!(
                    "duplicate key in field {i}"
                )));
            }
        }
        if pos != rest.len() {
            return Err(Error::InvalidMetadata(format!(
                "trailing data: {} byte(s) after {count} field(s)",
                rest.len() - pos
            )));
        }
        Ok(NodeMetadata { fields })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Metadatos de muestra: clave vacía, unicode multibyte, valor
    /// vacío y campos típicos. Las claves ordenan
    /// `"" < "infotext" < "inventory" < "owner"`.
    fn sample() -> NodeMetadata {
        let mut meta = NodeMetadata::new();
        meta.fields.insert("owner".to_string(), "ana".to_string());
        meta.fields
            .insert("infotext".to_string(), "signoños".to_string());
        meta.fields.insert("inventory".to_string(), String::new());
        meta.fields.insert(String::new(), "clave vacía".to_string());
        meta
    }

    #[test]
    fn new_metadata_is_empty() {
        let meta = NodeMetadata::new();
        assert!(meta.is_empty());
        assert_eq!(meta.len(), 0);
        assert_eq!(meta, NodeMetadata::default());
        // Metadata vacía: solo el contador (u32 BE = 0).
        assert_eq!(meta.to_bytes(), vec![0, 0, 0, 0]);
        assert_eq!(NodeMetadata::from_bytes(&[0, 0, 0, 0]).unwrap(), meta);
    }

    #[test]
    fn round_trip_with_unicode_and_empty_values() {
        let meta = sample();
        let bytes = meta.to_bytes();
        let decoded = NodeMetadata::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, meta);
        assert_eq!(decoded.len(), 4);
        // Re-serialización estable: el round-trip no deriva.
        assert_eq!(decoded.to_bytes(), bytes);
    }

    #[test]
    fn round_trip_preserves_empty_key() {
        let meta = sample();
        let decoded = NodeMetadata::from_bytes(&meta.to_bytes()).unwrap();
        assert_eq!(
            decoded.fields.get("").map(String::as_str),
            Some("clave vacía")
        );
    }

    #[test]
    fn exact_byte_layout_big_endian() {
        // {"a": "b"} → count=1, klen=1, 'a', vlen=1, 'b'.
        let mut meta = NodeMetadata::new();
        meta.fields.insert("a".to_string(), "b".to_string());
        assert_eq!(
            meta.to_bytes(),
            vec![
                0x00, 0x00, 0x00, 0x01, // count = 1 (u32 BE)
                0x00, 0x01, // klen = 1 (u16 BE)
                b'a', // clave
                0x00, 0x00, 0x00, 0x01, // vlen = 1 (u32 BE)
                b'b', // valor
            ]
        );

        // Valor vacío: vlen = 0 y sin bytes de valor.
        let mut meta = NodeMetadata::new();
        meta.fields.insert("k".to_string(), String::new());
        assert_eq!(meta.to_bytes(), vec![0, 0, 0, 1, 0, 1, b'k', 0, 0, 0, 0]);
    }

    #[test]
    fn field_order_is_deterministic() {
        // Mismo contenido insertado en distinto orden → valores iguales
        // y bytes idénticos (BTreeMap ordena por clave).
        let mut a = NodeMetadata::new();
        a.fields.insert("z".to_string(), "26".to_string());
        a.fields.insert("a".to_string(), "1".to_string());
        a.fields.insert("m".to_string(), "13".to_string());
        let mut b = NodeMetadata::new();
        b.fields.insert("m".to_string(), "13".to_string());
        b.fields.insert("z".to_string(), "26".to_string());
        b.fields.insert("a".to_string(), "1".to_string());
        assert_eq!(a, b);
        assert_eq!(a.to_bytes(), b.to_bytes());
        // Los campos se recorren ordenados por clave.
        let keys: Vec<String> = a.fields.keys().cloned().collect();
        assert_eq!(keys, ["a", "m", "z"]);
    }

    #[test]
    fn from_bytes_rejects_empty_input() {
        // Menos de 4 bytes: no hay contador.
        assert!(matches!(
            NodeMetadata::from_bytes(&[]),
            Err(Error::InvalidMetadata(_))
        ));
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0]),
            Err(Error::InvalidMetadata(_))
        ));
    }

    #[test]
    fn from_bytes_rejects_every_truncated_prefix() {
        let meta = sample();
        let bytes = meta.to_bytes();
        // Todo prefijo propio de una serialización válida se rechaza
        // (el parser consume determinísticamente y tarde o temprano
        // queda sin datos).
        for end in 4..bytes.len() {
            assert!(
                matches!(
                    NodeMetadata::from_bytes(&bytes[..end]),
                    Err(Error::InvalidMetadata(_))
                ),
                "la truncación a {end} bytes debería fallar"
            );
        }
    }

    #[test]
    fn from_bytes_rejects_impossible_counts_and_lengths() {
        // Contador que excede los datos disponibles (cada par necesita
        // >= 6 bytes): rechazado antes de iterar o asignar.
        assert!(matches!(
            NodeMetadata::from_bytes(&[0xFF, 0xFF, 0xFF, 0xFF]),
            Err(Error::InvalidMetadata(_))
        ));
        // klen que miente: pide 65535 bytes de clave con 1 a mano.
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0, 1, 0xFF, 0xFF, b'k']),
            Err(Error::InvalidMetadata(_))
        ));
        // vlen que miente: 4 GiB de valor con 0 bytes a mano.
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0, 1, 0, 1, b'k', 0xFF, 0xFF, 0xFF, 0xFF]),
            Err(Error::InvalidMetadata(_))
        ));
    }

    #[test]
    fn from_bytes_rejects_invalid_utf8() {
        // Clave inválida (0xFF no es UTF-8).
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0, 1, 0, 1, 0xFF, 0, 0, 0, 0]),
            Err(Error::InvalidMetadata(_))
        ));
        // Valor inválido.
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0, 1, 0, 1, b'k', 0, 0, 0, 1, 0xFF]),
            Err(Error::InvalidMetadata(_))
        ));
    }

    #[test]
    fn from_bytes_rejects_duplicate_keys() {
        // Dos pares con la misma clave "a": el segundo es duplicado
        // (to_bytes nunca lo produce; aquí es corruptura).
        let bytes = [
            0, 0, 0, 2, // count = 2
            0, 1, b'a', 0, 0, 0, 1, b'1', // "a" -> "1"
            0, 1, b'a', 0, 0, 0, 1, b'2', // "a" -> "2" (duplicado)
        ];
        assert!(matches!(
            NodeMetadata::from_bytes(&bytes),
            Err(Error::InvalidMetadata(_))
        ));
    }

    #[test]
    fn from_bytes_rejects_trailing_data() {
        let mut bytes = {
            let mut meta = NodeMetadata::new();
            meta.fields.insert("a".to_string(), "b".to_string());
            meta.to_bytes()
        };
        bytes.push(0x00); // Byte sobrante tras el único par.
        assert!(matches!(
            NodeMetadata::from_bytes(&bytes),
            Err(Error::InvalidMetadata(_))
        ));
        // count = 0 con datos sobrantes también falla.
        assert!(matches!(
            NodeMetadata::from_bytes(&[0, 0, 0, 0, 0x7F]),
            Err(Error::InvalidMetadata(_))
        ));
    }
}
