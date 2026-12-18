//! Hash de contraseñas: formato `sha256$<salt_hex>$<hash_hex>`.
//!
//! El hash es `sha256(salt || password)` (la sal va primero, seguida de
//! la contraseña) y se calcula con `sha2` 0.11.
//!
//! ## API real de sha2 0.11 (verificada en la fuente, 0.11.3)
//!
//! `sha2` 0.11 se apoya en la reescritura `digest` 0.11 (nuevos traits
//! de nivel medio: `Update`, `FixedOutput`, `FixedOutputReset`), pero el
//! trait clásico `Digest` sigue existiendo y hay un blanket impl
//! `impl<D: FixedOutput + Default + Update + HashMarker> Digest for D`
//! (`digest-0.11.3/src/digest.rs`). `Sha256` cumple todos esos bounds
//! (los genera el macro `buffer_fixed!` de `sha2-0.11.3/src/lib.rs`),
//! por lo que `Sha256::new()` + `Digest::update` + `Digest::finalize`
//! funcionan tal cual. `finalize()` devuelve `Output<Sha256>` =
//! `hybrid_array::Array<u8, U32>`, que se convierte a `[u8; 32]` con
//! `.into()` (`From<Array<T, U>> for [T; N]`, sin feature gates).
//!
//! ## API real de rand 0.10 (verificada en la fuente, 0.10.5)
//!
//! `rand::rng()` devuelve un `ThreadRng` (base ChaCha20) cuyo
//! `TryRng::Error` es `Infallible` (`rand-0.10.5/src/rngs/thread.rs`),
//! y existe el blanket impl `impl<R: TryRng<Error = Infallible>> Rng
//! for R` (`rand_core-0.10.1/src/lib.rs`). Por tanto
//! `rand::rng().fill_bytes(&mut buf)` (vía el trait `rand::Rng`) es
//! infalible: no puede fallar ni paniquear, y no hace falta `unwrap`.

use rand::Rng;
use sha2::{Digest, Sha256};

/// Tamaño de la sal aleatoria, en bytes (16 bytes → 32 chars hex).
pub(super) const SALT_LEN: usize = 16;

/// Nombre del esquema de hash guardado en la primera parte del hash.
pub(super) const SCHEME: &str = "sha256";

/// Genera `len` bytes aleatorios criptográficamente seguros.
///
/// Usa `rand` 0.10 (`rand::rng()` → `ThreadRng`, ChaCha20; su
/// `TryRng::Error = Infallible` ⇒ `Rng::fill_bytes` no puede fallar,
/// verificado en la fuente de la crate).
pub(super) fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    rand::rng().fill_bytes(&mut buf);
    buf
}

/// Calcula `sha256(salt || password)`: la sal primero, la contraseña
/// después (el orden importa — testeado contra la API one-shot
/// `Digest::digest`).
pub(super) fn hash_password(salt: &[u8], password: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(password.as_bytes());
    hasher.finalize().into()
}

/// Construye el hash en formato de almacenamiento:
/// `sha256$<salt_hex>$<hash_hex>` (hex minúsculas).
pub(super) fn format_password_hash(salt: &[u8], password: &str) -> String {
    let hash = hash_password(salt, password);
    format!("{SCHEME}${}${}", to_hex(salt), to_hex(&hash))
}

/// Verifica `password` contra un hash almacenado.
///
/// Devuelve `false` ante cualquier discrepancia —incluido un hash
/// almacenado corrupto o malformado (fail closed)— y compara el hash
/// calculado con el almacenado en tiempo constante respecto al
/// contenido (`constant_time_eq`).
pub(super) fn verify_password(stored: &str, password: &str) -> bool {
    // Exactamente 3 partes separadas por '$' y esquema conocido; el
    // cuarto `None` rechaza hashes con partes sobrantes.
    let mut parts = stored.split('$');
    let (Some(scheme), Some(salt_hex), Some(hash_hex), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if scheme != SCHEME {
        return false;
    }
    let (Some(salt), Some(expected)) = (from_hex(salt_hex), from_hex(hash_hex)) else {
        return false;
    };
    let computed = hash_password(&salt, password);
    constant_time_eq(&computed, &expected)
}

/// Codifica bytes como hex en minúsculas.
pub(super) fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// Decodifica hex (acepta mayúsculas y minúsculas); `None` si la
/// longitud es impar o hay bytes que no son dígitos hex.
pub(super) fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().chunks(2) {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// Valor de un dígito hex; `None` si `b` no lo es.
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Compara dos slices de bytes en tiempo constante respecto al
/// contenido.
///
/// Patrón estándar de acumulación XOR: sin retorno anticipado ni ramas
/// dependientes de los datos comparados. Limitaciones honestas: la
/// comprobación de longitud NO es en tiempo constante (los dos hashes
/// comparados aquí miden siempre 32 bytes, así que en la práctica la
/// rama no depende de datos secretos), y sin una barrera del compilador
/// (la crate `subtle` no está en el workspace) el optimizador podría
/// teórico romper la garantía. Suficiente para comparar hashes
/// SHA-256 de 32 bytes en un servidor local; SRP-6a (fase 7) pedirá
/// criptografía de verdad.
pub(super) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        acc |= x ^ y;
    }
    acc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_validation() {
        assert_eq!(to_hex(&[]), "");
        assert_eq!(to_hex(&[0x00, 0x0f, 0xff, 0xa5]), "000fffa5");
        assert_eq!(from_hex("000fffa5").unwrap(), vec![0x00, 0x0f, 0xff, 0xa5]);
        // Mayúsculas también se aceptan al decodificar.
        assert_eq!(from_hex("000FFFA5").unwrap(), vec![0x00, 0x0f, 0xff, 0xa5]);
        assert_eq!(from_hex("").unwrap(), Vec::<u8>::new());
        assert_eq!(from_hex("abc"), None); // longitud impar
        assert_eq!(from_hex("0x12"), None); // caracteres no hex
        assert_eq!(from_hex("g h"), None); // espacios
    }

    #[test]
    fn constant_time_eq_basics() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab")); // distinta longitud
        assert!(!constant_time_eq(b"ab", b"abc"));
        // Diferencia solo en el último byte (lo que un `==` con retorno
        // anticipado cortocircuitaría).
        let a = [0u8; 32];
        let mut b = [0u8; 32];
        b[31] = 1;
        assert!(!constant_time_eq(&a, &b));
        assert!(constant_time_eq(&a, &a));
    }

    #[test]
    fn hash_is_sha256_of_salt_then_password() {
        // Orden verificado contra la API one-shot `Digest::digest`:
        // salt primero, password después ⇒ sha256("saltpw").
        let one_shot: [u8; 32] = Sha256::digest(b"saltpw").into();
        assert_eq!(hash_password(b"salt", "pw"), one_shot);
        // Y NO al revés (si el orden se invirtiera, esto fallaría):
        // sha256(password || salt) debe diferir de sha256(salt || password).
        let reversed: [u8; 32] = Sha256::digest(b"pwsalt").into();
        assert_ne!(hash_password(b"salt", "pw"), reversed);
    }

    #[test]
    fn known_sha256_vector() {
        // SHA-256 de la cadena vacía (vector conocido), con sal vacía.
        let h = format_password_hash(&[], "");
        let parts: Vec<&str> = h.split('$').collect();
        assert_eq!(
            parts[2],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(verify_password(&h, ""));
        assert!(!verify_password(&h, "x"));
    }

    #[test]
    fn hash_format_has_three_hex_parts() {
        let salt = random_bytes(SALT_LEN);
        let h = format_password_hash(&salt, "pw");
        let parts: Vec<&str> = h.split('$').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "sha256");
        // Sal: 16 bytes → 32 chars hex; hash: 32 bytes → 64 chars hex.
        assert_eq!(parts[1].len(), SALT_LEN * 2);
        assert_eq!(parts[2].len(), 64);
        assert!(parts[1].chars().all(|c| c.is_ascii_hexdigit()));
        assert!(parts[2].chars().all(|c| c.is_ascii_hexdigit()));
        // La sal codificada coincide con la generada.
        assert_eq!(from_hex(parts[1]).unwrap(), salt);
    }

    #[test]
    fn verify_rejects_malformed_and_corrupt() {
        assert!(!verify_password("", "pw"));
        assert!(!verify_password("sha256", "pw"));
        assert!(!verify_password("sha256$aa", "pw"));
        assert!(!verify_password("sha256$aa$bb", "pw")); // hex corto: longitudes distintas
        assert!(!verify_password("sha256$zz$yy", "pw")); // hex inválido
        assert!(!verify_password("md5$aa$bb", "pw")); // esquema distinto
        assert!(!verify_password("SHA256$aa$bb", "pw")); // esquema sensible a mayúsculas
        assert!(!verify_password("sha256$aa$bb$cc", "pw")); // parte sobrante
    }

    #[test]
    fn verify_roundtrip_and_wrong_password() {
        let salt = random_bytes(SALT_LEN);
        let h = format_password_hash(&salt, "correct horse");
        assert!(verify_password(&h, "correct horse"));
        assert!(!verify_password(&h, "Correct horse"));
        assert!(!verify_password(&h, ""));
        assert!(!verify_password(&h, "correct horsse"));
    }

    #[test]
    fn salts_are_random_same_password_different_hash() {
        // La misma contraseña con dos salts aleatorios distintos debe
        // producir hashes distintos; ambos verifican con su hash.
        let s1 = random_bytes(SALT_LEN);
        let s2 = random_bytes(SALT_LEN);
        assert_ne!(s1, s2);
        let h1 = format_password_hash(&s1, "same-password");
        let h2 = format_password_hash(&s2, "same-password");
        assert_ne!(h1, h2);
        assert!(verify_password(&h1, "same-password"));
        assert!(verify_password(&h2, "same-password"));
    }

    #[test]
    fn random_bytes_lengths() {
        assert_eq!(random_bytes(0), Vec::<u8>::new());
        assert_eq!(random_bytes(1).len(), 1);
        assert_eq!(random_bytes(64).len(), 64);
    }
}
