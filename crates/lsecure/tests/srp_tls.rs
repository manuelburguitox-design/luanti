//! Pruebas de integración offline: handshake TLS (loopback) + SRP-6a sobre el
//! canal de frames acotado. Sin red externa. Los certificados se generan con
//! `rcgen` (solo dev-dependency).

use lsecure::error::Error;
use lsecure::group::Group;
use lsecure::messages::{ClientProof, ClientPublic, ServerProof, ServerPublic};
use lsecure::session::{Client, Server};
use lsecure::tls::channel::{recv_frame, send_frame, DEFAULT_MAX_FRAME_SIZE};
use lsecure::tls::config::{cert_sha256, TlsClientConfig, TlsServerConfig};
use lsecure::verifier::{make_verifier, Verifier};
use lsecure::{Error as LsecureError, Result, SessionKey};
use rcgen::{Certificate, CertificateParams, SanType};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const MAX_FRAME: usize = DEFAULT_MAX_FRAME_SIZE;

/// Genera un certificado autofirmado válido para `localhost` (DER) y su
/// clave privada (DER).
fn localhost_cert() -> (Certificate, Vec<u8>, Vec<u8>) {
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![SanType::DnsName("localhost".to_string())];
    let cert = Certificate::from_params(params).unwrap();
    let cert_der = cert.serialize_der().unwrap();
    let key_der = cert.serialize_private_key_der();
    (cert, cert_der, key_der)
}

/// SRP del servidor sobre un flujo TLS ya autenticado.
async fn srp_server<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    group: Group,
    verifier: &Verifier,
) -> Result<SessionKey> {
    let mut stream = stream;
    let bytes = recv_frame(&mut stream, MAX_FRAME).await?;
    let client_pub: ClientPublic = lsecure::messages::deserialize(&bytes)?;
    let (server, server_pub) = Server::receive_client(group, verifier, &client_pub)?;
    send_frame(
        &mut stream,
        &lsecure::messages::serialize(&server_pub)?,
        MAX_FRAME,
    )
    .await?;
    let bytes = recv_frame(&mut stream, MAX_FRAME).await?;
    let client_proof: ClientProof = lsecure::messages::deserialize(&bytes)?;
    let server_session = server.verify_client_proof(&client_proof)?;
    let server_proof = server.server_proof()?;
    send_frame(
        &mut stream,
        &lsecure::messages::serialize(&server_proof)?,
        MAX_FRAME,
    )
    .await?;
    Ok(server_session)
}

/// SRP del cliente sobre un flujo TLS ya autenticado.
async fn srp_client<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    group: Group,
    username: &str,
    password: &str,
) -> Result<SessionKey> {
    let mut stream = stream;
    let (mut client, client_pub) =
        Client::start(group, username.to_string(), password.to_string())?;
    send_frame(
        &mut stream,
        &lsecure::messages::serialize(&client_pub)?,
        MAX_FRAME,
    )
    .await?;
    let bytes = recv_frame(&mut stream, MAX_FRAME).await?;
    let server_pub: ServerPublic = lsecure::messages::deserialize(&bytes)?;
    let client_proof = client.receive_server(&server_pub)?;
    send_frame(
        &mut stream,
        &lsecure::messages::serialize(&client_proof)?,
        MAX_FRAME,
    )
    .await?;
    let bytes = recv_frame(&mut stream, MAX_FRAME).await?;
    let server_proof: ServerProof = lsecure::messages::deserialize(&bytes)?;
    let client_session = client.verify_server_proof(&server_proof)?;
    Ok(client_session)
}

/// Servidor TLS + SRP que acepta una conexión y devuelve la sesión del
/// servidor (o el error de autenticación).
async fn run_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    group: Group,
    verifier: Verifier,
) -> Result<SessionKey> {
    let (tcp, _) = listener.accept().await.unwrap();
    let stream = acceptor
        .accept(tcp)
        .await
        .map_err(|e| Error::TlsHandshake(format!("servidor TLS: {e}")))?;
    srp_server(stream, group, &verifier).await
}

#[tokio::test]
async fn srp_over_tls_mutual_auth_derives_equal_keys() {
    let (_cert, cert_der, key_der) = localhost_cert();
    let server_config = TlsServerConfig::new(&cert_der, &key_der).unwrap();
    let acceptor = TlsAcceptor::from(server_config.config);

    // Pin del certificado del servidor (SHA-256).
    let client_config = TlsClientConfig::with_pin(&cert_der).unwrap();
    let connector = TlsConnector::from(client_config.config);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let salt = [0x11u8; 16];
    let verifier = make_verifier(&Group::default(), "alice", "password123", &salt);
    let server_group = Group::default();

    let server_handle = tokio::spawn(run_server(listener, acceptor, server_group, verifier));

    let tcp = TcpStream::connect(addr).await.unwrap();
    let domain = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let stream = connector.connect(domain, tcp).await.unwrap();

    let client_group = Group::default();
    let client_session = srp_client(stream, client_group, "alice", "password123")
        .await
        .unwrap();
    let server_session = server_handle.await.unwrap().unwrap();

    assert_eq!(client_session.as_bytes(), server_session.as_bytes());
    assert_eq!(client_session.as_bytes().len(), 20); // SHA-1
    assert!(!client_session.as_bytes().is_empty());

    // El pin del certificado coincide con su hash.
    let pin = cert_sha256(&cert_der);
    assert_eq!(client_config.pin, Some(pin));
}

#[tokio::test]
async fn srp_over_tls_wrong_password_rejected() {
    let (_cert, cert_der, key_der) = localhost_cert();
    let server_config = TlsServerConfig::new(&cert_der, &key_der).unwrap();
    let acceptor = TlsAcceptor::from(server_config.config);

    let client_config = TlsClientConfig::with_pin(&cert_der).unwrap();
    let connector = TlsConnector::from(client_config.config);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let salt = [0x22u8; 16];
    let verifier = make_verifier(&Group::default(), "bob", "correct", &salt);
    let server_group = Group::default();

    let server_handle = tokio::spawn(run_server(listener, acceptor, server_group, verifier));

    let tcp = TcpStream::connect(addr).await.unwrap();
    let domain = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let stream = connector.connect(domain, tcp).await.unwrap();

    let client_group = Group::default();
    // El cliente usa una contraseña distinta a la del verifier: el servidor
    // rechaza M1.
    let client_result = srp_client(stream, client_group, "bob", "WRONG").await;
    let server_result = server_handle.await.unwrap();

    // El servidor detecta la prueba M1 falsa.
    assert!(matches!(server_result, Err(LsecureError::ProofMismatch(_))));
    // El cliente tampoco obtiene una sesión válida (cierra o falla la prueba
    // del servidor).
    assert!(client_result.is_err());
}

#[tokio::test]
async fn tls_wrong_pin_rejected() {
    let (_cert1, cert1_der, key1_der) = localhost_cert();
    let (_cert2, cert2_der, _key2_der) = localhost_cert();
    assert_ne!(cert_sha256(&cert1_der), cert_sha256(&cert2_der));

    let server_config = TlsServerConfig::new(&cert1_der, &key1_der).unwrap();
    let acceptor = TlsAcceptor::from(server_config.config);

    // El cliente pintea el certificado 2, pero el servidor presenta el 1.
    let client_config = TlsClientConfig::with_pin(&cert2_der).unwrap();
    let connector = TlsConnector::from(client_config.config);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_handle = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        acceptor.accept(tcp).await
    });

    let tcp = TcpStream::connect(addr).await.unwrap();
    let domain = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let err = connector.connect(domain, tcp).await.unwrap_err();

    // El handshake TLS falla por pin/certificado no trusted.
    let _ = server_handle.await.unwrap();
    let msg = err.to_string();
    assert!(
        msg.contains("certificate") || msg.contains("invalid") || msg.contains("pin"),
        "mensaje inesperado: {msg}"
    );
}
