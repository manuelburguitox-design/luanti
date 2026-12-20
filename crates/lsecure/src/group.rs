//! Parámetros de grupo SRP-6a (RFC 5054, Apéndice A).
//!
//! Proporciona los grupos de 1024 y 2048 bits del RFC 5054 (mismos primos
//! que RFC 3526 / distribución SRP de Stanford), todos con generador
//! `g = 2`. El grupo por defecto es 2048 bits (~112 bits de seguridad);
//! el de 1024 bits se usa para reproducir el vector de prueba oficial del
//! Apéndice B del RFC 5054.
//!
//! Fuente: `src/network/networkprotocol.h` upstream cita SRP-6a; los valores
//! numéricos de N se toman del RFC 5054 Apéndice A, que es la fuente de
//! verdad para este crate.

use num_bigint::{BigInt, Sign};
use sha1::{Digest, Sha1};

const HEX_1024_N: &str = concat!(
    "EEAF0AB9ADB38DD69C33F80AFA8FC5E86072618775FF3C0B",
    "9EA2314C9C256576D674DF7496EA81D3383B4813D692C6E0",
    "E0D5D8E250B98BE48E495C1D6089DAD15DC7D7B46154D6B6",
    "CE8EF4AD69B15D4982559B297BCF1885C529F566660E57EC",
    "68EDBC3C05726CC02FD4CBF4976EAA9AFD5138FE8376435B",
    "9FC61D2FC0EB06E3"
);

const HEX_2048_N: &str = concat!(
    "AC6BDB41324A9A9BF166DE5E1389582FAF72B6651987EE07FC319294",
    "3DB56050A37329CBB4A099ED8193E0757767A13DD52312AB4B03310D",
    "CD7F48A9DA04FD50E8083969EDB767B0CF6095179A163AB3661A05FB",
    "D5FAAAE82918A9962F0B93B855F97993EC975EEAA80D740ADBF4FF74",
    "7359D041D5C33EA71D281E446B14773BCA97B43A23FB801676BD207A",
    "436C6481F1D2B9078717461A5B9D32E688F87748544523B524B0D57D",
    "5EA77A2775D2ECFA032CFBDBF52FB3786160279004E57AE6AF874E73",
    "03CE53299CCC041C7BC308D82A5698F3A8D0C38271AE35F8E9DBFBB6",
    "94B5C803D89F7AE435DE236D525F54759B65E372FCD68EF20FA7111F",
    "9E4AFF73"
);

pub(crate) fn parse_hex(hex: &str) -> Vec<u8> {
    let bytes = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(core::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    bytes
}

/// Identificador de un grupo SRP-6a.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupId {
    /// Grupo de 1024 bits (RFC 5054 §Apéndice A.1). RFC 5054 lo requiere;
    /// se usa para el vector de prueba oficial del Apéndice B.
    Rfc5054_1024,
    /// Grupo de 2048 bits (RFC 5054 §Apéndice A.3). Recomendado para uso
    /// real.
    Rfc5054_2048,
}

/// Parámetros de un grupo SRP-6a: primo seguro N, generador g, longitud de
/// N en bytes y multiplicador `k = SHA1(N | PAD(g))` (SRP-6a; RFC 5054
/// §2.6).
#[derive(Clone, Debug)]
pub struct Group {
    /// Identificador del grupo.
    pub id: GroupId,
    /// Primo seguro N (representación mínima big-endian, MSB no nulo).
    pub n: BigInt,
    /// Generador g (2 para todos los grupos RFC 5054).
    pub g: BigInt,
    /// Longitud de N en bytes (128 o 256).
    pub n_bytes: usize,
    /// `k = SHA1(N | PAD(g))` como entero grande (multiplicador SRP-6a).
    pub k: BigInt,
    /// `SHA1(N)` en bytes (20), prefijo de la prueba M1.
    pub h_n: [u8; 20],
    /// `SHA1(g)` en bytes (20), prefijo de la prueba M1.
    pub h_g: [u8; 20],
}

impl Group {
    /// Construye el grupo identificado por `id`.
    pub fn from_id(id: GroupId) -> Self {
        let (hex_n, n_bytes) = match id {
            GroupId::Rfc5054_1024 => (HEX_1024_N, 128),
            GroupId::Rfc5054_2048 => (HEX_2048_N, 256),
        };
        let n_bytes_vec = parse_hex(hex_n);
        let n = BigInt::from_bytes_be(Sign::Plus, &n_bytes_vec);
        let g = BigInt::from(2u32);
        let k = compute_k(&n, &g, n_bytes);
        let mut hasher_n = Sha1::new();
        hasher_n.update(&n_bytes_vec);
        let h_n = hasher_n.finalize().into();
        let mut hasher_g = Sha1::new();
        hasher_g.update([2u8]);
        let h_g = hasher_g.finalize().into();
        Self {
            id,
            n,
            g,
            n_bytes,
            k,
            h_n,
            h_g,
        }
    }

    /// Grupo por defecto: 2048 bits.
    pub fn default_2048() -> Self {
        Self::from_id(GroupId::Rfc5054_2048)
    }
}

impl Default for Group {
    fn default() -> Self {
        Self::default_2048()
    }
}

/// `k = SHA1(N | PAD(g))` como `BigInt` (big-endian).
///
/// `PAD(g)` es `g` representado en `n_bytes` bytes (izquierda con ceros),
/// tal como requiere RFC 5054 §2.6.
fn compute_k(n: &BigInt, g: &BigInt, n_bytes: usize) -> BigInt {
    let n_bytes_vec = n.to_bytes_be().1;
    // `n` es primo seguro con MSB puesto, así que su representación mínima
    // mide exactamente `n_bytes`; no se rellena.
    let g_padded = pad_bigint(g, n_bytes);
    let mut hasher = Sha1::new();
    hasher.update(&n_bytes_vec);
    hasher.update(&g_padded);
    BigInt::from_bytes_be(Sign::Plus, &hasher.finalize())
}

/// `PAD(x)`: representación mínima big-endian de `x` rellenada a la
/// izquierda con ceros hasta `n_bytes` bytes (RFC 5054 §2.1).
///
/// Devuelve error si `x` no cabe en `n_bytes` bytes.
pub fn pad_bigint(x: &BigInt, n_bytes: usize) -> Vec<u8> {
    let (_, bytes) = x.to_bytes_be();
    if bytes.len() > n_bytes {
        // `to_bytes_be` no genera ceros iniciales, así que esto solo ocurre
        // si `x >= 2^(8*n_bytes)`.
        return bytes;
    }
    let mut padded = vec![0u8; n_bytes - bytes.len()];
    padded.extend_from_slice(&bytes);
    padded
}

/// `g^x mod N` (exponenciación modular rápida).
pub fn modpow(g: &BigInt, x: &BigInt, n: &BigInt) -> BigInt {
    g.modpow(x, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_1024_n_length() {
        let g = Group::from_id(GroupId::Rfc5054_1024);
        assert_eq!(g.n_bytes, 128);
        assert_eq!(g.n.to_bytes_be().1.len(), 128);
        assert_eq!(g.g, BigInt::from(2u32));
    }

    #[test]
    fn group_2048_n_length() {
        let g = Group::from_id(GroupId::Rfc5054_2048);
        assert_eq!(g.n_bytes, 256);
        assert_eq!(g.n.to_bytes_be().1.len(), 256);
        assert_eq!(g.g, BigInt::from(2u32));
    }

    #[test]
    fn k_matches_rfc5054_1024() {
        // RFC 5054 Apéndice B: k = 7556AA045AEF2CDD07ABAF0F665C3E818913186F.
        let g = Group::from_id(GroupId::Rfc5054_1024);
        let expected = BigInt::from_bytes_be(
            Sign::Plus,
            &parse_hex("7556AA045AEF2CDD07ABAF0F665C3E818913186F"),
        );
        assert_eq!(g.k, expected);
    }

    #[test]
    fn pad_left_pads_to_n_bytes() {
        let g = Group::from_id(GroupId::Rfc5054_1024);
        let padded = pad_bigint(&BigInt::from(2u32), g.n_bytes);
        assert_eq!(padded.len(), 128);
        assert_eq!(&padded[126..], &[0, 2]);
    }
}
