//! Derivación del verifier SRP-6a (sin almacenar la contraseña en claro).
//!
//! `x = SHA1(s | SHA1(I | ":" | P))` y `v = g^x mod N` (RFC 5054 §2.4).
//! El servidor almacena únicamente `(sal, v)`; nunca la contraseña.

use crate::group::Group;
use num_bigint::{BigInt, Sign};
use sha1::{Digest, Sha1};
use zeroize::Zeroizing;

/// Verifier SRP de un usuario: nombre, sal y `v = g^x mod N`.
///
/// La contraseña nunca se almacena: solo se usa para derivar `x` y `v` en
/// el registro, y se descarta inmediatamente.
#[derive(Clone, Debug)]
pub struct Verifier {
    /// Nombre de usuario (case-sensitive).
    pub username: String,
    /// Sal aleatoria por registro (reutilizada en cada autenticación).
    pub salt: Vec<u8>,
    /// `v = g^x mod N`.
    pub v: BigInt,
}

/// `x = SHA1(s | SHA1(I | ":" | P))` como `BigInt` (big-endian).
///
/// El orden es determinista: primero `SHA1(I | ":" | P)`, luego se antepone
/// la sal `s` y se hashea de nuevo (RFC 5054 §2.4). No necesita el grupo;
/// se pasa el grupo solo por claridad del sitio de llamada.
pub fn compute_x(salt: &[u8], username: &str, password: &str) -> BigInt {
    let password = Zeroizing::new(password.to_string());

    let mut inner = Sha1::new();
    inner.update(username.as_bytes());
    inner.update(b":");
    inner.update(password.as_bytes());
    let inner_digest = inner.finalize();

    let mut outer = Sha1::new();
    outer.update(salt);
    outer.update(inner_digest);
    BigInt::from_bytes_be(Sign::Plus, &outer.finalize())
}

/// `v = g^x mod N`.
pub fn compute_verifier(group: &Group, x: &BigInt) -> BigInt {
    group.g.modpow(x, &group.n)
}

/// Crea el verifier de un usuario a partir de nombre, contraseña y una sal
/// aleatoria. Devuelve el verifier listo para almacenar.
pub fn make_verifier(group: &Group, username: &str, password: &str, salt: &[u8]) -> Verifier {
    let x = compute_x(salt, username, password);
    let v = compute_verifier(group, &x);
    Verifier {
        username: username.to_string(),
        salt: salt.to_vec(),
        v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::group::{parse_hex, GroupId};

    #[test]
    fn x_matches_rfc5054_1024() {
        // RFC 5054 Apéndice B.
        let salt = parse_hex("BEB25379D1A8581EB5A727673A2441EE");
        let expected_x = BigInt::from_bytes_be(
            Sign::Plus,
            &parse_hex("94B7555AABE9127CC58CCF4993DB6CF84D16C124"),
        );
        let x = compute_x(&salt, "alice", "password123");
        assert_eq!(x, expected_x);
    }

    #[test]
    fn v_matches_rfc5054_1024() {
        // RFC 5054 Apéndice B.
        let group = Group::from_id(GroupId::Rfc5054_1024);
        let salt = parse_hex("BEB25379D1A8581EB5A727673A2441EE");
        let expected_v = BigInt::from_bytes_be(
            Sign::Plus,
            &parse_hex(
                "7E273DE8696FFC4F4E337D05B4B375BEB0DDE1569E8FA00A9886D8129BADA1F1822223CA1A605B530E379BA4729FDC59F105B4787E5186F5C671085A1447B52A48CF1970B4FB6F8400BBF4CEBFBB168152E08AB5EA53D15C1AFF87B2B9DA6E04E058AD51CC72BFC9033B564E26480D78E955A5E29E7AB245DB2BE315E2099AFB",
            ),
        );
        let x = compute_x(&salt, "alice", "password123");
        let v = compute_verifier(&group, &x);
        assert_eq!(v, expected_v);
    }

    #[test]
    fn make_verifier_bundles_salt_and_v() {
        let group = Group::default();
        let salt = [0x42u8; 16];
        let verifier = make_verifier(&group, "bob", "secret", &salt);
        assert_eq!(verifier.username, "bob");
        assert_eq!(verifier.salt, salt);
        assert_eq!(
            verifier.v,
            group.g.modpow(&compute_x(&salt, "bob", "secret"), &group.n)
        );
    }

    #[test]
    fn same_password_different_salt_different_v() {
        let group = Group::default();
        let v1 = make_verifier(&group, "u", "pw", &[1u8; 16]).v;
        let v2 = make_verifier(&group, "u", "pw", &[2u8; 16]).v;
        assert_ne!(v1, v2);
    }

    #[test]
    fn wrong_password_does_not_reproduce_v() {
        let group = Group::default();
        let salt = [9u8; 16];
        let verifier = make_verifier(&group, "u", "correct", &salt);
        let x_wrong = compute_x(&salt, "u", "wrong");
        assert_ne!(compute_verifier(&group, &x_wrong), verifier.v);
    }

    #[test]
    fn x_is_deterministic() {
        let x1 = compute_x(&[1, 2, 3], "alice", "pw");
        let x2 = compute_x(&[1, 2, 3], "alice", "pw");
        assert_eq!(x1, x2);
    }
}
