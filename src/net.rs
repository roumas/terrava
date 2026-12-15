//! Outils réseau : trames JSON préfixées par leur longueur sur un flux QUIC,
//! et certificat auto-signé pour le développement.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result, bail};
use quinn::{RecvStream, SendStream};
use serde::{Serialize, de::DeserializeOwned};

const MAX_FRAME: usize = 1 << 20;

pub async fn write_frame<T: Serialize>(send: &mut SendStream, msg: &T) -> Result<()> {
    let bytes = serde_json::to_vec(msg)?;
    send.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    send.write_all(&bytes).await?;
    Ok(())
}

/// Lit une trame ; `Ok(None)` si le flux est terminé proprement.
pub async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<Option<T>> {
    let mut len = [0u8; 4];
    match recv.read_exact(&mut len).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        // Fermeture propre de la connexion par l'autre côté.
        Err(quinn::ReadExactError::ReadError(quinn::ReadError::ConnectionLost(
            quinn::ConnectionError::ApplicationClosed(_),
        ))) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("trame trop grande ({len} octets)");
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

/// Configuration serveur QUIC avec un certificat auto-signé « localhost ».
/// Le certificat est écrit dans `cert_path` pour que le client de test puisse
/// lui faire confiance.
pub fn server_config(cert_path: &Path) -> Result<quinn::ServerConfig> {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let cert_der = ck.cert.der().clone();
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der());
    if let Some(dir) = cert_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(cert_path, cert_der.as_ref())?;
    let mut cfg = quinn::ServerConfig::with_single_cert(vec![cert_der], key_der.into())?;
    let transport = Arc::get_mut(&mut cfg.transport).context("transport partagé")?;
    transport.keep_alive_interval(Some(std::time::Duration::from_secs(5)));
    Ok(cfg)
}

/// Configuration client QUIC qui fait confiance au certificat du serveur.
pub fn client_config(cert_path: &Path) -> Result<quinn::ClientConfig> {
    let der = std::fs::read(cert_path)
        .with_context(|| format!("lecture du certificat {}", cert_path.display()))?;
    let mut roots = rustls::RootCertStore::empty();
    roots.add(rustls::pki_types::CertificateDer::from(der))?;
    Ok(quinn::ClientConfig::with_root_certificates(Arc::new(
        roots,
    ))?)
}
