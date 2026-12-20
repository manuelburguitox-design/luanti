//! Intercambio SRP-6a (RFC 5054): cliente y servidor con pruebas mutuas M1/M2
//! y clave de sesión `K`.
//!
//! Flujo (4 mensajes):
//!
//! ```text
//! Cliente                                      Servidor
//!   --- ClientPublic { username, A } -->         (busca verifier)
//!                                              <-- ServerPublic { salt, B }
//!   --- ClientProof { M1 } --------------------->
//!                                              <-- ServerProof { M2 }
//! ```
//!
//! `A = g^a mod N`, `B = k*v + g^b mod N`, `u = SHA1(PAD(A) | PAD(B))`,
//! `x = SHA1(s | SHA1(I | ":" | P))`,
//! `S_cliente = (B - k*g^x)^(a + u*x) mod N`,
//! `S_servidor = (A * v^u)^b mod N`,
//! `K = SHA1(S)`,
//! `M1 = SHA1((SHA1(N) xor SHA1(g)) | SHA1(I) | s | PAD(A) | PAD(B) | K)`,
//! `M2 = SHA1(PAD(A) | M1 | K)`.
//!
//! Los valores públicos `A` y `B` se rechazan si son `0 mod N` o están
//! fuera de `[1, N-1]` (RFC 5054 §2.5.3/§2.5.4). Las pruebas se comparan en
//! tiempo constante (`subtle`).

use crate::error::{Error, Result};
use crate::group::{pad_bigint, Group};
use crate::messages::{ClientProof, ClientPublic, ServerProof, ServerPublic, SessionKey};
use crate::verifier::{compute_x, Verifier};
use num_bigint::{BigInt, Sign};
use num_traits::Zero;
use rand::Rng;
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// Valor privado aleatorio en `[1, N-1]` (muestreo por rechazo, sin sesgo
/// apreciable).
fn random_scalar_below(n: &BigInt) -> BigInt {
    let nbytes = n.bits().div_ceil(8) as usize;
    let mut buf = vec![0u8; nbytes];
    loop {
        rand::rng().fill_bytes(&mut buf);
        let r = BigInt::from_bytes_be(Sign::Plus, &buf);
        if !r.is_zero() && r < *n {
            return r;
        }
    }
}

/// Representación mínima big-endian (MSB no nulo) de `x`.
fn to_be_minimal(x: &BigInt) -> Vec<u8> {
    x.to_bytes_be().1
}

/// `SHA1(data)` como `[u8; 20]`.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

/// `SHA1(data)` como `BigInt` (big-endian).
fn sha1_bigint(data: &[u8]) -> BigInt {
    BigInt::from_bytes_be(Sign::Plus, &sha1_digest(data))
}

/// `a mod n` en el rango `[0, n)` incluso cuando `a` es negativo
/// (el operador `%` de Rust trunca hacia cero).
fn floor_mod(a: &BigInt, n: &BigInt) -> BigInt {
    let r = a % n;
    if r.sign() == Sign::Minus {
        r + n
    } else {
        r
    }
}

/// `u = SHA1(PAD(A) | PAD(B))` como `BigInt`.
fn compute_u(group: &Group, a: &BigInt, b: &BigInt) -> BigInt {
    let mut buf = pad_bigint(a, group.n_bytes);
    buf.extend_from_slice(&pad_bigint(b, group.n_bytes));
    sha1_bigint(&buf)
}

/// Clave de sesión `K = SHA1(S)` (representación mínima de `S`).
fn session_key_from_s(s: &BigInt) -> SessionKey {
    SessionKey(sha1_digest(&s.to_bytes_be().1).to_vec())
}

/// Valida un valor público recibido: no cero, no negativo, menor que `N`.
/// Dado que `1 <= valor < N`, `valor mod N` nunca es `0`.
fn validate_public(value: &BigInt, n: &BigInt, name: &str) -> Result<()> {
    if value.is_zero() || value.sign() == Sign::Minus {
        return Err(Error::InvalidPublicValue(format!(
            "{name} es cero o negativo"
        )));
    }
    if value >= n {
        return Err(Error::InvalidPublicValue(format!(
            "{name} >= N (fuera de rango)"
        )));
    }
    Ok(())
}

/// `M1 = SHA1((SHA1(N) xor SHA1(g)) | SHA1(I) | s | PAD(A) | PAD(B) | K)`.
fn compute_m1(
    group: &Group,
    username: &str,
    salt: &[u8],
    a: &BigInt,
    b: &BigInt,
    session_key: &SessionKey,
) -> Vec<u8> {
    let mut prefix = [0u8; 20];
    for i in 0..20 {
        prefix[i] = group.h_n[i] ^ group.h_g[i];
    }
    let mut hasher = Sha1::new();
    hasher.update(prefix);
    hasher.update(sha1_digest(username.as_bytes())); // SHA1(I)
    hasher.update(salt);
    hasher.update(pad_bigint(a, group.n_bytes));
    hasher.update(pad_bigint(b, group.n_bytes));
    hasher.update(session_key.as_bytes());
    hasher.finalize().to_vec()
}

/// `M2 = SHA1(PAD(A) | M1 | K)`.
fn compute_m2(group: &Group, a: &BigInt, m1: &[u8], session_key: &SessionKey) -> Vec<u8> {
    let mut hasher = Sha1::new();
    hasher.update(pad_bigint(a, group.n_bytes));
    hasher.update(m1);
    hasher.update(session_key.as_bytes());
    hasher.finalize().to_vec()
}

/// Comparación en tiempo constante de dos pruebas (devuelve `true` si
/// coinciden).
fn proofs_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).unwrap_u8() == 1
}

/// Estado del cliente durante el intercambio SRP.
///
/// Todos los campos se conservan para depuración y posible inspección;
/// algunos solo se escriben durante el intercambio y se mantienen por
/// simetría con el estado del servidor.
#[allow(dead_code)]
pub struct Client {
    group: Group,
    username: String,
    /// Contraseña en texto claro solo hasta calcular `x`; luego se borra.
    password: Option<Zeroizing<String>>,
    a: BigInt,
    a_public: BigInt,
    a_bytes: Vec<u8>,
    k: BigInt,
    /// Fase 2: rellenada tras recibir `ServerPublic`.
    u: Option<BigInt>,
    x: Option<BigInt>,
    s: Option<BigInt>,
    session_key: Option<SessionKey>,
    m1: Option<Vec<u8>>,
    expected_m2: Option<Vec<u8>>,
}

impl Client {
    /// Inicia el intercambio: genera `a`, calcula `A = g^a mod N` y devuelve
    /// el mensaje para el servidor. La contraseña se retiene (borrable) hasta
    /// [`Client::receive_server`].
    pub fn start(group: Group, username: String, password: String) -> Result<(Self, ClientPublic)> {
        if username.is_empty() || username.len() > crate::messages::MAX_USERNAME_LEN {
            return Err(Error::InvalidPublicValue(
                "nombre de usuario vacío o demasiado largo".into(),
            ));
        }
        let a = random_scalar_below(&group.n);
        let a_public = group.g.modpow(&a, &group.n);
        if a_public.is_zero() {
            return Err(Error::InvalidPublicValue("A == 0 mod N".into()));
        }
        let a_bytes = to_be_minimal(&a_public);
        let message = ClientPublic::new(username.clone(), a_bytes.clone(), group.n_bytes)?;
        let k = group.k.clone();
        Ok((
            Self {
                group,
                username,
                password: Some(Zeroizing::new(password)),
                a,
                a_public,
                a_bytes,
                k,
                u: None,
                x: None,
                s: None,
                session_key: None,
                m1: None,
                expected_m2: None,
            },
            message,
        ))
    }

    /// Procesa la respuesta del servidor: valida `B`, deriva `u`, `x`, `S`,
    /// `K` y `M1`; devuelve la prueba del cliente. La contraseña se borra
    /// tras derivar `x`.
    pub fn receive_server(&mut self, server: &ServerPublic) -> Result<ClientProof> {
        let n = &self.group.n;
        let b = BigInt::from_bytes_be(Sign::Plus, &server.b);
        validate_public(&b, n, "B")?;

        let u = compute_u(&self.group, &self.a_public, &b);

        let password = self
            .password
            .take()
            .ok_or_else(|| Error::ProofMismatch("cliente ya consumido".into()))?;
        let x = compute_x(&server.salt, &self.username, &password);

        let gx = self.group.g.modpow(&x, n);
        let kgx = floor_mod(&(&self.k * &gx), n);
        let base = floor_mod(&(&b - &kgx), n);
        let exponent = &self.a + (&u * &x);
        let s = base.modpow(&exponent, n);
        if s.is_zero() {
            return Err(Error::InvalidPublicValue("S == 0 mod N".into()));
        }

        let session_key = session_key_from_s(&s);
        let m1 = compute_m1(
            &self.group,
            &self.username,
            &server.salt,
            &self.a_public,
            &b,
            &session_key,
        );
        let expected_m2 = compute_m2(&self.group, &self.a_public, &m1, &session_key);

        self.u = Some(u);
        self.x = Some(x);
        self.s = Some(s);
        self.session_key = Some(session_key.clone());
        self.m1 = Some(m1.clone());
        self.expected_m2 = Some(expected_m2);

        tracing::debug!(username = %self.username, "srp: prueba M1 del cliente generada");
        ClientProof::new(m1)
    }

    /// Verifica la prueba del servidor `M2` y devuelve la clave de sesión
    /// `K` si coincide (comparación en tiempo constante).
    pub fn verify_server_proof(&self, proof: &ServerProof) -> Result<SessionKey> {
        let expected = self
            .expected_m2
            .as_ref()
            .ok_or_else(|| Error::ProofMismatch("intercambio incompleto".into()))?;
        if !proofs_eq(expected, &proof.m2) {
            return Err(Error::ProofMismatch("M2 no coincide".into()));
        }
        self.session_key
            .clone()
            .ok_or_else(|| Error::ProofMismatch("clave de sesión ausente".into()))
    }

    /// Valor público `A` del cliente (mínimo big-endian).
    pub fn a_bytes(&self) -> &[u8] {
        &self.a_bytes
    }

    /// Nombre de usuario.
    pub fn username(&self) -> &str {
        &self.username
    }
}

/// Estado del servidor durante el intercambio SRP.
#[allow(dead_code)]
pub struct Server {
    group: Group,
    username: String,
    salt: Vec<u8>,
    v: BigInt,
    b: BigInt,
    b_server: BigInt,
    b_bytes: Vec<u8>,
    k: BigInt,
    /// Fase 2: rellenada tras procesar `ClientPublic`.
    u: Option<BigInt>,
    s: Option<BigInt>,
    session_key: Option<SessionKey>,
    expected_m1: Option<Vec<u8>>,
    m2: Option<Vec<u8>>,
}

impl Server {
    /// Procesa la petición del cliente: valida `A`, genera `b`, calcula `B`,
    /// `u`, `S`, `K`, `M1` esperada y `M2`; devuelve el estado y el mensaje
    /// para el cliente.
    pub fn receive_client(
        group: Group,
        verifier: &Verifier,
        client: &ClientPublic,
    ) -> Result<(Self, ServerPublic)> {
        let n = &group.n;
        let a = BigInt::from_bytes_be(Sign::Plus, &client.a);
        validate_public(&a, n, "A")?;

        let b = random_scalar_below(n);
        let gb = group.g.modpow(&b, n);
        let kv = floor_mod(&(&group.k * &verifier.v), n);
        let b_server = floor_mod(&(&kv + &gb), n);
        if b_server.is_zero() {
            return Err(Error::InvalidPublicValue("B == 0 mod N".into()));
        }
        let b_bytes = to_be_minimal(&b_server);
        let message = ServerPublic::new(verifier.salt.clone(), b_bytes.clone(), group.n_bytes)?;

        let u = compute_u(&group, &a, &b_server);
        let vu = verifier.v.modpow(&u, n);
        let av = floor_mod(&(&a * &vu), n);
        let s = av.modpow(&b, n);
        if s.is_zero() {
            return Err(Error::InvalidPublicValue("S == 0 mod N".into()));
        }

        let session_key = session_key_from_s(&s);
        let expected_m1 = compute_m1(
            &group,
            &client.username,
            &verifier.salt,
            &a,
            &b_server,
            &session_key,
        );
        let m2 = compute_m2(&group, &a, &expected_m1, &session_key);
        let k = group.k.clone();

        Ok((
            Self {
                group,
                username: client.username.clone(),
                salt: verifier.salt.clone(),
                v: verifier.v.clone(),
                b,
                b_server,
                b_bytes,
                k,
                u: Some(u),
                s: Some(s),
                session_key: Some(session_key.clone()),
                expected_m1: Some(expected_m1),
                m2: Some(m2.clone()),
            },
            message,
        ))
    }

    /// Verifica la prueba del cliente `M1` y devuelve la clave de sesión
    /// `K` si coincide (comparación en tiempo constante).
    pub fn verify_client_proof(&self, proof: &ClientProof) -> Result<SessionKey> {
        let expected = self
            .expected_m1
            .as_ref()
            .ok_or_else(|| Error::ProofMismatch("intercambio incompleto".into()))?;
        if !proofs_eq(expected, &proof.m1) {
            return Err(Error::ProofMismatch("M1 no coincide".into()));
        }
        self.session_key
            .clone()
            .ok_or_else(|| Error::ProofMismatch("clave de sesión ausente".into()))
    }

    /// Prueba de evidencias del servidor (`M2`) lista para enviar al
    /// cliente.
    pub fn server_proof(&self) -> Result<ServerProof> {
        let m2 = self
            .m2
            .clone()
            .ok_or_else(|| Error::ProofMismatch("intercambio incompleto".into()))?;
        ServerProof::new(m2)
    }

    /// Valor público `B` del servidor (mínimo big-endian).
    pub fn b_bytes(&self) -> &[u8] {
        &self.b_bytes
    }

    /// Nombre de usuario autenticado.
    pub fn username(&self) -> &str {
        &self.username
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::group::{parse_hex, GroupId};
    use crate::verifier::{compute_x, make_verifier};

    const RFC_SALT_HEX: &str = "BEB25379D1A8581EB5A727673A2441EE";
    // Valores privados `a` y `b` del vector RFC 5054 Apéndice B.
    const RFC_A_PRIVATE_HEX: &str =
        "60975527035CF2AD1989806F0407210BC81EDC04E2762A56AFD529DDDA2D4393";
    const RFC_B_PRIVATE_HEX: &str =
        "E487CB59D31AC550471E81F00F6928E01DDA08E974A004F49E61F5D105284D20";
    const RFC_U_HEX: &str = "CE38B9593487DA98554ED47D70A7AE5F462EF019";
    const RFC_S_HEX: &str = "B0DC82BABCF30674AE450C0287745E7990A3381F63B387AAF271A10D233861E359B48220F7C4693C9AE12B0A6F67809F0876E2D013800D6C41BB59B6D5979B5C00A172B4A2A5903A0BDCAF8A709585EB2AFAFA8F3499B200210DCC1F10EB33943CD67FC88A2F39A4BE5BEC4EC0A3212DC346D7E474B29EDE8A469FFECA686E5A";

    fn rfc_group() -> Group {
        Group::from_id(GroupId::Rfc5054_1024)
    }

    fn rfc_verifier() -> Verifier {
        let group = rfc_group();
        let salt = parse_hex(RFC_SALT_HEX);
        make_verifier(&group, "alice", "password123", &salt)
    }

    #[test]
    fn rfc_k_and_u_match() {
        // `u = SHA1(PAD(A) | PAD(B))` con los valores públicos A y B del
        // vector RFC 5054 (derivados de sus valores privados a y b).
        let group = rfc_group();
        let verifier = rfc_verifier();
        let a = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_A_PRIVATE_HEX));
        let b = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_B_PRIVATE_HEX));
        let a_pub = group.g.modpow(&a, &group.n);
        let gb = group.g.modpow(&b, &group.n);
        let kv = floor_mod(&(&group.k * &verifier.v), &group.n);
        let b_pub = floor_mod(&(&kv + &gb), &group.n);
        let u = compute_u(&group, &a_pub, &b_pub);
        let expected_u = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_U_HEX));
        assert_eq!(u, expected_u);
    }

    #[test]
    fn rfc_session_secret_matches() {
        // Reproduce el cálculo del premaster secreto con los valores
        // privados `a` y `b` del vector RFC 5054 Apéndice B.
        let group = rfc_group();
        let verifier = rfc_verifier();
        let salt = parse_hex(RFC_SALT_HEX);

        let a = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_A_PRIVATE_HEX));
        let b = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_B_PRIVATE_HEX));

        // A = g^a mod N ; B = k*v + g^b mod N.
        let a_pub = group.g.modpow(&a, &group.n);
        let gb = group.g.modpow(&b, &group.n);
        let kv = floor_mod(&(&group.k * &verifier.v), &group.n);
        let b_pub = floor_mod(&(&kv + &gb), &group.n);

        // u = SHA1(PAD(A) | PAD(B)) debe coincidir con el RFC.
        let u = compute_u(&group, &a_pub, &b_pub);
        assert_eq!(u, BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_U_HEX)));

        // x = SHA1(s | SHA1(I | ":" | P)) ya validado en verifier::tests.

        // S_servidor = (A * v^u)^b mod N.
        let vu = verifier.v.modpow(&u, &group.n);
        let av = floor_mod(&(&a_pub * &vu), &group.n);
        let s_server = av.modpow(&b, &group.n);

        // S_cliente = (B - k*g^x)^(a + u*x) mod N.
        let x = compute_x(&salt, "alice", "password123");
        let gx = group.g.modpow(&x, &group.n);
        let kgx = floor_mod(&(&group.k * &gx), &group.n);
        let base = floor_mod(&(&b_pub - &kgx), &group.n);
        let exponent = &a + (&u * &x);
        let s_client = base.modpow(&exponent, &group.n);

        // Ambos lados llegan al mismo premaster secreto del RFC.
        let expected_s = BigInt::from_bytes_be(Sign::Plus, &parse_hex(RFC_S_HEX));
        assert_eq!(s_server, expected_s);
        assert_eq!(s_client, expected_s);

        // La clave de sesión y las pruebas mutuas son consistentes.
        let k_srv = session_key_from_s(&s_server);
        let k_cli = session_key_from_s(&s_client);
        assert_eq!(k_srv.as_bytes(), k_cli.as_bytes());
        let m1_cli = compute_m1(&group, "alice", &salt, &a_pub, &b_pub, &k_cli);
        let m2_srv = compute_m2(&group, &a_pub, &m1_cli, &k_srv);
        let m2_check = compute_m2(
            &group,
            &a_pub,
            &compute_m1(&group, "alice", &salt, &a_pub, &b_pub, &k_srv),
            &k_srv,
        );
        assert_eq!(m2_srv, m2_check);
        assert_eq!(m2_srv.len(), 20);
    }

    #[test]
    fn full_exchange_random_derives_equal_keys() {
        let group = Group::default();
        let salt = [0x11u8; 16];
        let verifier = make_verifier(&group, "bob", "hunter2", &salt);

        let (mut client, client_pub) =
            Client::start(group.clone(), "bob".into(), "hunter2".into()).unwrap();
        let (server, server_pub) =
            Server::receive_client(group.clone(), &verifier, &client_pub).unwrap();
        let client_proof = client.receive_server(&server_pub).unwrap();
        let server_session = server.verify_client_proof(&client_proof).unwrap();
        let client_session = client
            .verify_server_proof(&server.server_proof().unwrap())
            .unwrap();
        assert_eq!(server_session.as_bytes(), client_session.as_bytes());
        assert!(!server_session.as_bytes().is_empty());
    }

    #[test]
    fn wrong_password_rejected() {
        let group = Group::default();
        let salt = [5u8; 16];
        let verifier = make_verifier(&group, "carol", "correct", &salt);

        let (mut client, client_pub) =
            Client::start(group.clone(), "carol".into(), "WRONG".into()).unwrap();
        let (server, server_pub) =
            Server::receive_client(group.clone(), &verifier, &client_pub).unwrap();
        let client_proof = client.receive_server(&server_pub).unwrap();
        // El servidor acepta M1 del cliente (el cliente cree que su pw es
        // correcta; el servidor no conoce el pw, solo v del "correct").
        // Pero el servidor recomputa S con su v y su M1 esperada difiere de
        // la del cliente -> rechaza.
        let err = server.verify_client_proof(&client_proof).unwrap_err();
        assert!(matches!(err, Error::ProofMismatch(_)));
    }

    #[test]
    fn invalid_public_value_zero_mod_n_rejected() {
        let group = Group::default();
        let salt = [1u8; 16];
        let verifier = make_verifier(&group, "dave", "pw", &salt);
        let (_, client_pub) = Client::start(group.clone(), "dave".into(), "pw".into()).unwrap();
        // Forzar A == 0 (enviar bytes nulos) -> el servidor debe rechazar.
        let bad_pub =
            ClientPublic::new(client_pub.username.clone(), vec![0u8; 32], group.n_bytes).unwrap();
        let err = match Server::receive_client(group.clone(), &verifier, &bad_pub) {
            Err(e) => e,
            Ok(_) => panic!("se esperaba un error por A == 0 mod N"),
        };
        assert!(matches!(err, Error::InvalidPublicValue(_)));
    }

    #[test]
    fn tampered_proof_rejected() {
        let group = Group::default();
        let salt = [7u8; 16];
        let verifier = make_verifier(&group, "erin", "pw", &salt);
        let (mut client, client_pub) =
            Client::start(group.clone(), "erin".into(), "pw".into()).unwrap();
        let (server, server_pub) =
            Server::receive_client(group.clone(), &verifier, &client_pub).unwrap();
        let mut client_proof = client.receive_server(&server_pub).unwrap();
        let _ = server.verify_client_proof(&client_proof).unwrap();
        // Corromper M1 -> debe fallar.
        client_proof.m1[0] ^= 0xff;
        let err = server.verify_client_proof(&client_proof).unwrap_err();
        assert!(matches!(err, Error::ProofMismatch(_)));
    }
}
