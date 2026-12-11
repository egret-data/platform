//! The internal PKI behind mTLS to the dbt session pods (#961).
//!
//! * [`Ca`]: an ECDSA P-256 CA that issues two kinds of certificate. A **server** certificate per
//!   session pod (SAN `dbt-s-<session>.egret.internal`, valid 24 h) and egret's own **client**
//!   certificate (CN `egret-control`, valid 24 h, re-issued in memory when under 8 h are left).
//! * [`Pki`]: what the Kubernetes launcher holds. It loads the CAs from the database
//!   ([`crate::pki_store`]), hands out one `reqwest` client per CA (trusting only that CA,
//!   presenting a client certificate that CA signed) and resolves the stable session host names
//!   to pod IPs, because a pod's IP is not known before the pod exists.
//!
//! A pod verifies the client against the `ca.crt` in its own Secret, so after `rotate-ca` the
//! sessions that started under the old CA keep being served by a client certificate of the old
//! CA, for as long as the old CA key can be decrypted. A retired CA is trusted for
//! [`RETIRED_TRUST`] (no certificate it signed outlives that).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType,
};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rustls::client::ResolvesClientCert;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use uuid::Uuid;

/// The only identity egret presents; the pods refuse any other subject.
pub const CLIENT_CN: &str = "egret-control";
/// Domain of the stable per-session host names.
pub const SERVER_DOMAIN: &str = "egret.internal";
/// Lifetime of a session pod's server certificate (and of egret's client certificate).
pub const LEAF_TTL: Duration = Duration::from_secs(24 * 3600);
/// Sessions older than this are stopped (the certificate has one hour more).
pub const MAX_SESSION_AGE: Duration = Duration::from_secs(23 * 3600);
/// egret re-issues its client certificate when fewer than this are left.
pub const CLIENT_RENEW_BELOW: Duration = Duration::from_secs(8 * 3600);
/// How long a retired CA is still trusted: every certificate it signed is dead by then.
pub const RETIRED_TRUST: Duration = Duration::from_secs(25 * 3600);
/// CAs are re-read from the database at most this often (another replica may have rotated).
pub const REFRESH_EVERY: Duration = Duration::from_secs(30);
const CA_YEARS: i64 = 10;
const BACKDATE: Duration = Duration::from_secs(300);

/// `dbt-s-<session>.egret.internal`: the host name egret uses (and the pod's certificate names)
/// for a session pod.
pub fn host_for(pod_name: &str) -> String {
    format!("{pod_name}.{SERVER_DOMAIN}")
}

/// A certificate and its key, PEM for the Secret and DER for rustls.
pub struct Leaf {
    pub cert_pem: String,
    pub key_pem: String,
    cert_der: CertificateDer<'static>,
    key_der: Vec<u8>,
    pub not_after: DateTime<Utc>,
}

impl std::fmt::Debug for Leaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Leaf(not_after={})", self.not_after)
    }
}

/// An internal CA that can sign.
pub struct Ca {
    pub id: Uuid,
    pub cert_pem: String,
    cert_der: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
}

fn ca_params(id: Uuid) -> CertificateParams {
    let mut p = CertificateParams::default();
    p.distinguished_name.push(
        DnType::CommonName,
        format!("egret dbt internal CA {}", id.simple()),
    );
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p
}

fn at(t: DateTime<Utc>) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t.timestamp())
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
}

fn dur(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::hours(24))
}

impl Ca {
    /// A new CA. Returns it with the PEM of its private key (the caller seals it before storing).
    pub fn generate() -> Result<(Ca, String), String> {
        let id = Uuid::new_v4();
        let key = KeyPair::generate().map_err(|e| format!("generating the CA key: {e}"))?;
        let key_pem = key.serialize_pem();
        let mut params = ca_params(id);
        let now = Utc::now();
        params.not_before = at(now - dur(BACKDATE));
        params.not_after = at(now + chrono::Duration::days(365 * CA_YEARS));
        let cert = params
            .self_signed(&key)
            .map_err(|e| format!("self-signing the CA: {e}"))?;
        let ca = Ca {
            id,
            cert_pem: cert.pem(),
            cert_der: cert.der().clone(),
            issuer: Issuer::new(ca_params(id), key),
        };
        Ok((ca, key_pem))
    }

    /// A stored CA: its id, certificate and (unsealed) key.
    pub fn load(id: Uuid, cert_pem: &str, key_pem: &str) -> Result<Ca, String> {
        let key = KeyPair::from_pem(key_pem).map_err(|e| format!("reading the CA key: {e}"))?;
        let cert_der = der_of(cert_pem)?;
        Ok(Ca {
            id,
            cert_pem: cert_pem.to_string(),
            cert_der,
            issuer: Issuer::new(ca_params(id), key),
        })
    }

    pub fn cert_der(&self) -> &CertificateDer<'static> {
        &self.cert_der
    }

    fn issue(
        &self,
        cn: &str,
        sans: Vec<SanType>,
        usage: ExtendedKeyUsagePurpose,
        ttl: Duration,
    ) -> Result<Leaf, String> {
        let key = KeyPair::generate().map_err(|e| format!("generating a key: {e}"))?;
        let mut p = CertificateParams::default();
        p.distinguished_name.push(DnType::CommonName, cn);
        p.subject_alt_names = sans;
        p.extended_key_usages = vec![usage];
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.use_authority_key_identifier_extension = true;
        let now = Utc::now();
        let not_after = now + dur(ttl);
        p.not_before = at(now - dur(BACKDATE));
        p.not_after = at(not_after);
        let cert = p
            .signed_by(&key, &self.issuer)
            .map_err(|e| format!("signing a certificate: {e}"))?;
        Ok(Leaf {
            cert_pem: cert.pem(),
            key_pem: key.serialize_pem(),
            cert_der: cert.der().clone(),
            key_der: key.serialize_der(),
            not_after,
        })
    }

    /// The certificate of one session pod: it names only `host` (see [`host_for`]).
    pub fn issue_server(&self, host: &str, ttl: Duration) -> Result<Leaf, String> {
        let san = host
            .to_string()
            .try_into()
            .map_err(|e| format!("host name {host:?}: {e}"))?;
        self.issue(
            host,
            vec![SanType::DnsName(san)],
            ExtendedKeyUsagePurpose::ServerAuth,
            ttl,
        )
    }

    /// egret's own certificate for calling the pods.
    pub fn issue_client(&self, ttl: Duration) -> Result<Leaf, String> {
        self.issue(CLIENT_CN, vec![], ExtendedKeyUsagePurpose::ClientAuth, ttl)
    }
}

/// The DER of the first certificate in `pem`.
pub fn der_of(pem: &str) -> Result<CertificateDer<'static>, String> {
    CertificateDer::from_pem_slice(pem.as_bytes())
        .map_err(|e| format!("reading a certificate: {e}"))
}

/// A client certificate that renews itself: each handshake checks what is left and issues a new
/// one in memory (a few hundred microseconds of CPU) when under [`CLIENT_RENEW_BELOW`] remain.
/// A long session therefore never meets an expired client certificate, and nothing is written
/// to disk.
struct RotatingClientCert {
    ca: Arc<Ca>,
    provider: Arc<CryptoProvider>,
    current: Mutex<(Arc<CertifiedKey>, DateTime<Utc>)>,
}

impl std::fmt::Debug for RotatingClientCert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RotatingClientCert(ca={})", self.ca.id)
    }
}

impl RotatingClientCert {
    fn new(ca: Arc<Ca>, provider: Arc<CryptoProvider>) -> Result<Self, String> {
        let first = Self::mint(&ca, &provider)?;
        Ok(Self {
            ca,
            provider,
            current: Mutex::new(first),
        })
    }

    fn mint(
        ca: &Ca,
        provider: &CryptoProvider,
    ) -> Result<(Arc<CertifiedKey>, DateTime<Utc>), String> {
        let leaf = ca.issue_client(LEAF_TTL)?;
        let key = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                leaf.key_der.clone(),
            )))
            .map_err(|e| format!("loading the client key: {e}"))?;
        let renew_at = leaf.not_after - dur(CLIENT_RENEW_BELOW);
        Ok((
            Arc::new(CertifiedKey::new(vec![leaf.cert_der], key)),
            renew_at,
        ))
    }
}

impl ResolvesClientCert for RotatingClientCert {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[rustls::SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        let mut cur = self.current.lock().unwrap_or_else(|p| p.into_inner());
        if Utc::now() >= cur.1 {
            match Self::mint(&self.ca, &self.provider) {
                Ok(next) => *cur = next,
                Err(e) => {
                    tracing::warn!(error = %e, "dbt mTLS: could not renew the client certificate")
                }
            }
        }
        Some(cur.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// Session host name -> pod IP. The pod's IP is only known once it runs, and its certificate
/// is issued before, so egret calls the stable name and resolves it here.
#[derive(Default)]
pub struct PodDns(RwLock<HashMap<String, IpAddr>>);

impl PodDns {
    pub fn set(&self, host: &str, ip: IpAddr) {
        self.0
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(host.to_string(), ip);
    }

    pub fn forget(&self, host: &str) {
        self.0
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(host);
    }

    pub fn get(&self, host: &str) -> Option<IpAddr> {
        self.0
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(host)
            .copied()
    }
}

impl Resolve for PodDns {
    fn resolve(&self, name: Name) -> Resolving {
        let found = self.get(name.as_str());
        Box::pin(async move {
            match found {
                // Port 0: reqwest takes the port from the URL.
                Some(ip) => Ok(Box::new(std::iter::once(SocketAddr::new(ip, 0))) as Addrs),
                None => Err("unknown dbt session host".into()),
            }
        })
    }
}

/// A `reqwest` client that trusts only `ca`, presents a client certificate `ca` signed, and
/// resolves session hosts through `dns`.
pub fn build_client(ca: Arc<Ca>, dns: Arc<PodDns>) -> Result<reqwest::Client, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(ca.cert_der.clone())
        .map_err(|e| format!("trusting the CA: {e}"))?;
    let resolver = Arc::new(RotatingClientCert::new(ca, provider.clone())?);
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| format!("TLS versions: {e}"))?
        .with_root_certificates(roots)
        .with_client_cert_resolver(resolver);
    crate::proxy::client_builder()
        .use_preconfigured_tls(cfg)
        .dns_resolver(dns)
        .build()
        .map_err(|e| format!("building the TLS client: {e}"))
}

/// One CA as loaded from the database.
pub struct LoadedCa {
    pub id: Uuid,
    pub cert_pem: String,
    pub retired_at: Option<DateTime<Utc>>,
    /// `Err` when the key cannot be unsealed (the master key changed): the certificate is still
    /// trusted for verification but nothing can be signed with it.
    pub signer: Result<Arc<Ca>, String>,
}

/// What [`Pki`] knows of the CAs at one moment.
#[derive(Default)]
pub struct CaSet {
    pub cas: Vec<LoadedCa>,
    /// Why there is no usable CA at all (no master key, key cannot be unsealed, nothing stored).
    pub unavailable: Option<String>,
}

impl CaSet {
    pub fn active(&self) -> Result<Arc<Ca>, String> {
        if let Some(why) = &self.unavailable {
            return Err(why.clone());
        }
        let c = self
            .cas
            .iter()
            .find(|c| c.retired_at.is_none())
            .ok_or("no active internal CA")?;
        c.signer.clone()
    }

    pub fn signer(&self, id: Uuid) -> Result<Arc<Ca>, String> {
        self.cas
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| "the CA that signed this session is no longer trusted".to_string())?
            .signer
            .clone()
    }

    /// The CA whose certificate is `pem`, if it is still trusted (active, or retired recently).
    pub fn matching(&self, pem: &str) -> Option<Uuid> {
        let der = der_of(pem).ok()?;
        self.cas
            .iter()
            .find(|c| der_of(&c.cert_pem).is_ok_and(|d| d == der))
            .map(|c| c.id)
    }
}

/// The launcher's view of the PKI.
pub struct Pki {
    store: crate::pki_store::CaStore,
    pub dns: Arc<PodDns>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    loaded: Option<(Instant, Arc<CaSet>)>,
    clients: HashMap<Uuid, reqwest::Client>,
}

impl Pki {
    pub fn new(store: crate::pki_store::CaStore) -> Self {
        Self {
            store,
            dns: Arc::new(PodDns::default()),
            state: Mutex::new(State::default()),
        }
    }

    /// Startup: make sure there is a CA (generated once, under an advisory lock) and say so in
    /// the log. Never generates a replacement for a CA whose key cannot be unsealed.
    pub async fn init(&self) {
        match self.store.ensure().await {
            Ok(()) => {}
            Err(e) => tracing::error!(error = %e, "dbt mTLS: cannot prepare the internal CA"),
        }
        let _ = self.refresh(true).await;
    }

    /// The CAs, re-read when stale. A failed read keeps the last good set.
    pub async fn refresh(&self, force: bool) -> Arc<CaSet> {
        {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((at, set)) = &st.loaded {
                if !force && at.elapsed() < REFRESH_EVERY {
                    return set.clone();
                }
            }
        }
        match self.store.load().await {
            Ok(set) => {
                let set = Arc::new(set);
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.loaded = Some((Instant::now(), set.clone()));
                // A client is built from one CA's signer; drop those that left the set.
                st.clients
                    .retain(|id, _| set.cas.iter().any(|c| c.id == *id));
                set
            }
            Err(e) => {
                tracing::warn!(error = %e, "dbt mTLS: cannot read the internal CAs");
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.loaded
                    .as_ref()
                    .map(|(_, s)| s.clone())
                    .unwrap_or_else(|| {
                        Arc::new(CaSet {
                            cas: vec![],
                            unavailable: Some(format!("cannot read the internal CAs: {e}")),
                        })
                    })
            }
        }
    }

    /// The `reqwest` client for sessions signed by `ca` (built once, then shared).
    pub async fn client_for(&self, ca: Uuid) -> Result<reqwest::Client, String> {
        let set = self.refresh(false).await;
        {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(c) = st.clients.get(&ca) {
                return Ok(c.clone());
            }
        }
        let signer = set.signer(ca)?;
        let client = build_client(signer, self.dns.clone())?;
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clients
            .insert(ca, client.clone());
        Ok(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::server::WebPkiClientVerifier;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use x509_parser::prelude::*;

    fn ca() -> Arc<Ca> {
        let (ca, key_pem) = Ca::generate().unwrap();
        // The way the store reloads it.
        Arc::new(Ca::load(ca.id, &ca.cert_pem, &key_pem).unwrap())
    }

    fn parse(pem: &str) -> Vec<u8> {
        der_of(pem).unwrap().to_vec()
    }

    fn secs(not_after: &ASN1Time, not_before: &ASN1Time) -> i64 {
        not_after.timestamp() - not_before.timestamp()
    }

    #[test]
    fn the_ca_is_a_p256_ca_valid_ten_years() {
        let c = ca();
        let der = parse(&c.cert_pem);
        let (_, x) = X509Certificate::from_der(&der).unwrap();
        assert!(x.is_ca());
        let v = x.validity();
        let years = (secs(&v.not_after, &v.not_before) as f64) / (365.0 * 86400.0);
        assert!((9.9..10.1).contains(&years), "{years}");
        assert!(x.public_key().algorithm.algorithm.to_string() == "1.2.840.10045.2.1");
        // Self-signed.
        x.verify_signature(None).unwrap();
    }

    #[test]
    fn a_server_certificate_names_only_its_session_host_and_lasts_a_day() {
        let c = ca();
        let host = host_for("dbt-s-0123456789abcdef");
        let leaf = c.issue_server(&host, LEAF_TTL).unwrap();
        let der = parse(&leaf.cert_pem);
        let (_, x) = X509Certificate::from_der(&der).unwrap();
        let sans: Vec<String> = x
            .subject_alternative_name()
            .unwrap()
            .unwrap()
            .value
            .general_names
            .iter()
            .map(|g| g.to_string())
            .collect();
        assert_eq!(sans.len(), 1, "{sans:?}");
        assert!(
            sans[0].contains("dbt-s-0123456789abcdef.egret.internal"),
            "{sans:?}"
        );
        assert!(!x.is_ca());
        let v = x.validity();
        // 24 h plus the five minutes the start is backdated for clock skew.
        let span = secs(&v.not_after, &v.not_before);
        assert!((24 * 3600..=24 * 3600 + 600).contains(&span), "{span}");
        assert!(leaf.not_after > Utc::now() + chrono::Duration::hours(23));
        let ca_der = parse(&c.cert_pem);
        let (_, ca_x) = X509Certificate::from_der(&ca_der).unwrap();
        x.verify_signature(Some(ca_x.public_key())).unwrap();
        // Not signed by another CA.
        let other = ca();
        let other_der = parse(&other.cert_pem);
        let (_, other_x) = X509Certificate::from_der(&other_der).unwrap();
        assert!(x.verify_signature(Some(other_x.public_key())).is_err());
    }

    #[test]
    fn the_client_certificate_is_egret_control_for_client_auth_only() {
        let leaf = ca().issue_client(LEAF_TTL).unwrap();
        let der = parse(&leaf.cert_pem);
        let (_, x) = X509Certificate::from_der(&der).unwrap();
        let cn = x
            .subject()
            .iter_common_name()
            .next()
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(cn, CLIENT_CN);
        let eku = x.extended_key_usage().unwrap().unwrap().value;
        assert!(eku.client_auth && !eku.server_auth);
    }

    #[test]
    fn the_private_key_is_not_in_the_debug_output() {
        let leaf = ca().issue_client(LEAF_TTL).unwrap();
        let shown = format!("{leaf:?}");
        assert!(!shown.contains("PRIVATE") && !shown.contains(&leaf.key_pem));
    }

    #[test]
    fn a_ca_set_matches_a_certificate_to_the_ca_that_is_still_trusted() {
        let (a, a_key) = Ca::generate().unwrap();
        let (b, _) = Ca::generate().unwrap();
        let set = CaSet {
            cas: vec![LoadedCa {
                id: a.id,
                cert_pem: a.cert_pem.clone(),
                retired_at: Some(Utc::now()),
                signer: Ca::load(a.id, &a.cert_pem, &a_key).map(Arc::new),
            }],
            unavailable: None,
        };
        assert_eq!(
            set.matching(&a.cert_pem),
            Some(a.id),
            "a retired CA is still trusted"
        );
        assert_eq!(set.matching(&b.cert_pem), None);
        assert!(set.signer(a.id).is_ok());
        assert!(set.signer(b.id).is_err());
        // Nothing active: no new session can be signed.
        assert!(set.active().is_err());
    }

    /// A TLS server that requires a client certificate of `trusts`, answers 200 and reports the
    /// outcome of each handshake on the channel.
    async fn serve(
        server_ca: &Ca,
        host: &str,
        trusts: &Ca,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<bool>) {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let leaf = server_ca.issue_server(host, LEAF_TTL).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(trusts.cert_der().clone()).unwrap();
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                .build()
                .unwrap();
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![der_of(&leaf.cert_pem).unwrap()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.key_der.clone())),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    match acceptor.accept(s).await {
                        Ok(mut t) => {
                            let mut buf = [0u8; 1024];
                            let _ = t.read(&mut buf).await;
                            let _ = t
                                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                                .await;
                            let _ = t.shutdown().await;
                            let _ = tx.send(true);
                        }
                        Err(_) => {
                            let _ = tx.send(false);
                        }
                    }
                });
            }
        });
        (port, rx)
    }

    #[tokio::test]
    async fn a_call_by_session_host_name_reaches_the_pod_ip_over_mutual_tls() {
        let c = ca();
        let host = host_for("dbt-s-aaaa");
        let (port, mut seen) = serve(&c, &host, &c).await;
        let dns = Arc::new(PodDns::default());
        dns.set(&host, "127.0.0.1".parse().unwrap());
        let client = build_client(c, dns).unwrap();
        let r = client
            .get(format!("https://{host}:{port}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.text().await.unwrap(), "ok");
        assert_eq!(seen.recv().await, Some(true));
    }

    #[tokio::test]
    async fn a_pod_whose_certificate_another_ca_signed_is_not_trusted() {
        let (mine, other) = (ca(), ca());
        let host = host_for("dbt-s-bbbb");
        let (port, _seen) = serve(&other, &host, &mine).await;
        let dns = Arc::new(PodDns::default());
        dns.set(&host, "127.0.0.1".parse().unwrap());
        let client = build_client(mine, dns).unwrap();
        let e = client
            .get(format!("https://{host}:{port}/"))
            .send()
            .await
            .unwrap_err();
        assert!(crate::proxy::is_tls_failure(&e), "{e:?}");
    }

    #[tokio::test]
    async fn a_pod_serving_another_sessions_host_name_is_refused() {
        let c = ca();
        let (port, _seen) = serve(&c, &host_for("dbt-s-cccc"), &c).await;
        let dns = Arc::new(PodDns::default());
        dns.set(&host_for("dbt-s-dddd"), "127.0.0.1".parse().unwrap());
        let client = build_client(c, dns).unwrap();
        let e = client
            .get(format!("https://{}:{port}/", host_for("dbt-s-dddd")))
            .send()
            .await
            .unwrap_err();
        assert!(crate::proxy::is_tls_failure(&e), "{e:?}");
    }

    #[tokio::test]
    async fn a_client_certificate_from_another_ca_is_refused_by_the_pod() {
        // The pod trusts only `theirs`; egret presents a certificate of `mine`.
        let (mine, theirs) = (ca(), ca());
        let host = host_for("dbt-s-eeee");
        // The pod's own certificate is from `mine`, so egret trusts it: only the client side fails.
        let (port, mut seen) = serve(&mine, &host, &theirs).await;
        let dns = Arc::new(PodDns::default());
        dns.set(&host, "127.0.0.1".parse().unwrap());
        let client = build_client(mine, dns).unwrap();
        let r = client.get(format!("https://{host}:{port}/")).send().await;
        assert!(r.is_err(), "the pod must not answer");
        assert_eq!(seen.recv().await, Some(false));
    }

    #[tokio::test]
    async fn a_session_host_nobody_registered_does_not_resolve() {
        let client = build_client(ca(), Arc::new(PodDns::default())).unwrap();
        assert!(client
            .get("https://dbt-s-ffff.egret.internal:8080/")
            .send()
            .await
            .is_err());
    }

    #[test]
    fn the_client_certificate_renews_itself_when_under_eight_hours_remain() {
        let c = ca();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let r = RotatingClientCert::new(c, provider).unwrap();
        let first = r.resolve(&[], &[]).unwrap();
        assert!(
            Arc::ptr_eq(&first, &r.resolve(&[], &[]).unwrap()),
            "fresh: reused"
        );
        // Seven hours left.
        r.current.lock().unwrap().1 = Utc::now() - chrono::Duration::seconds(1);
        let next = r.resolve(&[], &[]).unwrap();
        assert!(!Arc::ptr_eq(&first, &next), "re-issued");
        assert!(r.current.lock().unwrap().1 > Utc::now() + chrono::Duration::hours(15));
    }
}
