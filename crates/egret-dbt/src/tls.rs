//! mTLS between egret and a dbt session pod (#961).
//!
//! egret holds a private CA. For each session it issues a SERVER certificate for the pod
//! (SAN `dbt-s-<session>.dbt.egret.internal`, serverAuth only) and one CLIENT certificate for
//! itself (clientAuth only). The pod only accepts clients signed by the CA; egret only talks to
//! a host whose certificate is signed by the CA and names that session, so a pod can neither be
//! impersonated by another pod nor be reached by anything but egret. The per-session bearer
//! stays on top as the second factor.
//!
//! Off by default (`dbt.pod.tls.mode = off`): nothing here is used and traffic is plain HTTP.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};
use time::OffsetDateTime;
use uuid::Uuid;

use egret_config::DbtTlsConfig;

/// Domain suffix of the names pods are reached by. Never resolved by DNS: egret pins the pod
/// IP with `resolve`, the name only has to match the certificate.
pub const POD_DOMAIN: &str = "dbt.egret.internal";
/// Lifetime of the CA `auto` mode generates in memory (restart = new CA).
const AUTO_CA_DAYS: i64 = 30;
/// Certificates start slightly in the past so a little clock skew between egret and a node
/// does not make a fresh certificate "not yet valid".
const SKEW: i64 = 5 * 60;
/// A session whose pod certificate has less than this left is stopped by the reaper.
pub const MIN_REMAINING: chrono::Duration = chrono::Duration::hours(1);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Host name a session's pod is reached by (and certified for).
pub fn host_for(session: Uuid) -> String {
    format!("dbt-s-{}.{POD_DOMAIN}", session.simple())
}

/// What the launcher puts into a pod: its own certificate and key plus the CA clients must
/// chain to. The private key exists only here, in the Secret/file written for that pod.
#[derive(Clone)]
pub struct PodTls {
    pub host: String,
    pub cert_pem: String,
    pub key_pem: String,
    pub ca_pem: String,
    pub not_after: DateTime<Utc>,
}

impl std::fmt::Debug for PodTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PodTls")
            .field("host", &self.host)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

/// Where egret reaches a TLS pod: the certified name and the address it really lives on.
#[derive(Debug, Clone)]
pub struct TlsRoute {
    pub host: String,
    pub ip: IpAddr,
    pub not_after: DateTime<Utc>,
}

pub struct DbtCa {
    issuer: Issuer<'static, KeyPair>,
    ca_pem: String,
    /// Extra trust anchor for a CA rotation: trusted by egret's client and added to the bundle
    /// pods get, so pods started before and after the switch accept each other's certificates.
    prev_pem: Option<String>,
    ttl: chrono::Duration,
    /// Egret's own client certificate (cert + key PEM), valid for `ttl` from `client_born`.
    client: std::sync::Mutex<Option<(DateTime<Utc>, String)>>,
}

fn err<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

fn odt(t: DateTime<Utc>) -> Result<OffsetDateTime, String> {
    OffsetDateTime::from_unix_timestamp(t.timestamp()).map_err(err("time"))
}

fn dn(cn: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    dn
}

impl DbtCa {
    /// `None` when TLS is off. `auto` generates a CA in memory (single process, dev);
    /// `required` reads the CA the operator provisioned, and fails when it cannot.
    pub fn from_config(cfg: &DbtTlsConfig) -> Result<Option<Self>, String> {
        let ttl = chrono::Duration::hours(cfg.cert_ttl_hours as i64);
        match cfg.mode.as_str() {
            "off" | "" => Ok(None),
            "auto" => Self::generate(ttl).map(Some),
            "required" => {
                let read = |p: &str| {
                    std::fs::read_to_string(Path::new(p))
                        .map_err(|e| format!("dbt.pod.tls: cannot read {p}: {e}"))
                };
                let cert = read(&cfg.ca_cert_file)?;
                let key = read(&cfg.ca_key_file)?;
                let prev = if cfg.ca_prev_cert_file.is_empty() {
                    None
                } else {
                    Some(read(&cfg.ca_prev_cert_file)?)
                };
                Self::from_pem(&cert, &key, prev, ttl).map(Some)
            }
            m => Err(format!(
                "dbt.pod.tls.mode `{m}` is not off, auto or required"
            )),
        }
    }

    pub fn generate(ttl: chrono::Duration) -> Result<Self, String> {
        let (cert, key) = Self::generate_material()?;
        Self::from_pem(&cert, &key, None, ttl)
    }

    /// A fresh CA as `(cert_pem, key_pem)`.
    pub(crate) fn generate_material() -> Result<(String, String), String> {
        let key = KeyPair::generate().map_err(err("ca key"))?;
        let mut p = CertificateParams::new(vec![]).map_err(err("ca params"))?;
        // A non-empty DN, a CA basic constraint and keyCertSign are all required by strict
        // verifiers (OpenSSL 3 / Python 3.13+, Java).
        p.distinguished_name = dn("egret-dbt-ca");
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let now = Utc::now();
        p.not_before = odt(now - chrono::Duration::seconds(SKEW))?;
        p.not_after = odt(now + chrono::Duration::days(AUTO_CA_DAYS))?;
        let cert = p.self_signed(&key).map_err(err("ca sign"))?;
        Ok((cert.pem(), key.serialize_pem()))
    }

    pub fn from_pem(
        cert_pem: &str,
        key_pem: &str,
        prev_pem: Option<String>,
        ttl: chrono::Duration,
    ) -> Result<Self, String> {
        let key = KeyPair::from_pem(key_pem).map_err(err("ca key"))?;
        let issuer = Issuer::from_ca_cert_pem(cert_pem, key).map_err(err("ca cert"))?;
        Ok(Self {
            issuer,
            ca_pem: cert_pem.to_string(),
            prev_pem,
            ttl,
            client: std::sync::Mutex::new(None),
        })
    }

    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// The trust bundle a pod is given: the current CA, then the rotation anchor if any.
    fn bundle(&self) -> String {
        match &self.prev_pem {
            Some(p) => format!("{}\n{p}", self.ca_pem),
            None => self.ca_pem.clone(),
        }
    }

    fn leaf(
        &self,
        cn: &str,
        san: Option<&str>,
        eku: ExtendedKeyUsagePurpose,
        ttl: chrono::Duration,
    ) -> Result<(String, String, DateTime<Utc>), String> {
        let key = KeyPair::generate().map_err(err("key"))?;
        let mut p = CertificateParams::new(vec![]).map_err(err("params"))?;
        p.distinguished_name = dn(cn);
        if let Some(h) = san {
            p.subject_alt_names = vec![SanType::DnsName(h.try_into().map_err(err("san"))?)];
        }
        p.is_ca = IsCa::ExplicitNoCa;
        // Python 3.13+ / OpenSSL 3 verify strictly: a non-self-signed certificate needs an
        // authority key identifier.
        p.use_authority_key_identifier_extension = true;
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.extended_key_usages = vec![eku];
        let now = Utc::now();
        let not_after = now + ttl;
        p.not_before = odt(now - chrono::Duration::seconds(SKEW))?;
        p.not_after = odt(not_after)?;
        let cert = p.signed_by(&key, &self.issuer).map_err(err("sign"))?;
        Ok((cert.pem(), key.serialize_pem(), not_after))
    }

    /// A certificate for the pod of `session`; valid for that host name only.
    pub fn issue_pod(&self, session: Uuid) -> Result<PodTls, String> {
        let host = host_for(session);
        let (cert_pem, key_pem, not_after) = self.leaf(
            "egret-dbt-pod",
            Some(&host),
            ExtendedKeyUsagePurpose::ServerAuth,
            self.ttl,
        )?;
        Ok(PodTls {
            host,
            cert_pem,
            key_pem,
            ca_pem: self.bundle(),
            not_after,
        })
    }

    /// Egret's client identity (cert then key, PEM). It is valid for twice `ttl` and replaced
    /// after one `ttl`, so a client built from it at any time outlives a pod certificate issued
    /// at the same moment (a `Runtime` keeps its client for the whole life of the pod).
    fn client_identity(&self) -> Result<String, String> {
        let mut g = self.client.lock().unwrap();
        if let Some((born, pem)) = g.as_ref() {
            if Utc::now() - *born < self.ttl {
                return Ok(pem.clone());
            }
        }
        let (cert, key, _) = self.leaf(
            "egret",
            None,
            ExtendedKeyUsagePurpose::ClientAuth,
            self.ttl * 2,
        )?;
        let pem = format!("{cert}{key}");
        *g = Some((Utc::now(), pem.clone()));
        Ok(pem)
    }

    /// The HTTP client for one pod: only that pod's name resolves (to its real address), only
    /// the CA is trusted, TLS 1.3, egret presents its client certificate.
    pub fn client_for(&self, route: &TlsRoute, port_hint: u16) -> Result<reqwest::Client, String> {
        let mut b = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(CALL_TIMEOUT)
            .use_rustls_tls()
            .tls_built_in_root_certs(false)
            .min_tls_version(reqwest::tls::Version::TLS_1_3)
            .resolve(&route.host, SocketAddr::new(route.ip, port_hint))
            .identity(
                reqwest::Identity::from_pem(self.client_identity()?.as_bytes())
                    .map_err(err("client identity"))?,
            );
        for pem in std::iter::once(&self.ca_pem).chain(self.prev_pem.iter()) {
            b = b.add_root_certificate(
                reqwest::Certificate::from_pem(pem.as_bytes()).map_err(err("ca root"))?,
            );
        }
        b.build().map_err(err("client"))
    }
}

/// Did this request fail in the TLS layer (wrong CA, expired or not-yet-valid certificate, a
/// name that does not match, a pod that does not speak TLS, a refused client certificate)? A
/// plain network error (nothing listening, a timeout) is not one. Decided by what is in the
/// error chain, never by the text of a message.
pub fn is_tls_failure(e: &reqwest::Error) -> bool {
    in_chain(e)
}

/// `io::Error::source` skips the error it wraps (it returns that error's own source), so a
/// rustls error inside an io error inside an io error is only found by looking at `get_ref`.
fn in_chain(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if e.is::<rustls::Error>() {
            return true;
        }
        if let Some(inner) = e
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
        {
            if in_chain(inner) {
                return true;
            }
        }
        cur = e.source();
    }
    false
}

/// Endpoint URL of a TLS pod's port.
pub fn url(host: &str, port: u16) -> String {
    format!("https://{host}:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio_rustls::rustls::server::WebPkiClientVerifier;
    use tokio_rustls::rustls::{RootCertStore, ServerConfig};
    use tokio_rustls::TlsAcceptor;

    fn ca() -> DbtCa {
        DbtCa::generate(chrono::Duration::hours(72)).unwrap()
    }

    fn der(pem_str: &str) -> Vec<CertificateDer<'static>> {
        let mut r = pem_str.as_bytes();
        rustls_pemfile_certs(&mut r)
    }

    // Minimal PEM walk so the test needs no extra crate.
    fn rustls_pemfile_certs(r: &mut &[u8]) -> Vec<CertificateDer<'static>> {
        let s = std::str::from_utf8(r).unwrap();
        s.split("-----BEGIN CERTIFICATE-----")
            .skip(1)
            .map(|b| {
                let body = b.split("-----END CERTIFICATE-----").next().unwrap();
                let body: String = body.split_whitespace().collect();
                use base64::Engine;
                CertificateDer::from(
                    base64::engine::general_purpose::STANDARD
                        .decode(body)
                        .unwrap(),
                )
            })
            .collect()
    }

    fn key_der(pem_str: &str) -> PrivateKeyDer<'static> {
        let body: String = pem_str
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect::<Vec<_>>()
            .concat();
        use base64::Engine;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(body)
            .unwrap();
        PrivateKeyDer::Pkcs8(raw.into())
    }

    /// A TLS 1.3 server that requires a client certificate signed by `trust`, answers `ok` to
    /// whoever completes the handshake. Returns its port.
    async fn server(pod: &PodTls, trust: &str) -> u16 {
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        let mut roots = RootCertStore::empty();
        for c in der(trust) {
            roots.add(c).unwrap();
        }
        let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
            .build()
            .unwrap();
        let cfg =
            ServerConfig::builder_with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])
                .with_client_cert_verifier(verifier)
                .with_single_cert(der(&pod.cert_pem), key_der(&pod.key_pem))
                .unwrap();
        let acc = TlsAcceptor::from(Arc::new(cfg));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let acc = acc.clone();
                tokio::spawn(async move {
                    let Ok(mut t) = acc.accept(s).await else {
                        return;
                    };
                    let mut buf = [0u8; 1024];
                    let _ = t.read(&mut buf).await;
                    let _ = t
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = t.shutdown().await;
                });
            }
        });
        port
    }

    fn route(host: &str) -> TlsRoute {
        TlsRoute {
            host: host.into(),
            ip: "127.0.0.1".parse().unwrap(),
            not_after: Utc::now(),
        }
    }

    async fn get(c: &reqwest::Client, host: &str, port: u16) -> Result<String, reqwest::Error> {
        c.get(url(host, port)).send().await?.text().await
    }

    #[tokio::test]
    async fn the_session_pod_and_egret_trust_each_other() {
        let ca = ca();
        let s = Uuid::new_v4();
        let pod = ca.issue_pod(s).unwrap();
        let port = server(&pod, ca.ca_pem()).await;
        let c = ca.client_for(&route(&pod.host), port).unwrap();
        assert_eq!(get(&c, &pod.host, port).await.unwrap(), "ok");
    }

    #[tokio::test]
    async fn a_pod_certified_for_another_session_is_refused() {
        let ca = ca();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let other = ca.issue_pod(b).unwrap();
        // The pod of session B answers on the address of session A.
        let port = server(&other, ca.ca_pem()).await;
        let host_a = host_for(a);
        let c = ca.client_for(&route(&host_a), port).unwrap();
        assert!(get(&c, &host_a, port).await.is_err());
    }

    #[tokio::test]
    async fn a_pod_signed_by_a_foreign_ca_is_refused() {
        let (mine, theirs) = (ca(), ca());
        let s = Uuid::new_v4();
        let pod = theirs.issue_pod(s).unwrap();
        let port = server(&pod, theirs.ca_pem()).await;
        let c = mine.client_for(&route(&pod.host), port).unwrap();
        assert!(get(&c, &pod.host, port).await.is_err());
    }

    #[tokio::test]
    async fn a_server_that_wants_another_clients_ca_refuses_egret() {
        let (mine, theirs) = (ca(), ca());
        let pod = mine.issue_pod(Uuid::new_v4()).unwrap();
        // Pod trusts only `theirs` as client CA: egret's certificate does not chain to it.
        let port = server(&pod, theirs.ca_pem()).await;
        let c = mine.client_for(&route(&pod.host), port).unwrap();
        assert!(get(&c, &pod.host, port).await.is_err());
    }

    #[tokio::test]
    async fn an_expired_pod_certificate_is_refused() {
        let ca = DbtCa::generate(chrono::Duration::hours(-1)).unwrap();
        let pod = ca.issue_pod(Uuid::new_v4()).unwrap();
        let port = server(&pod, ca.ca_pem()).await;
        let c = ca.client_for(&route(&pod.host), port).unwrap();
        assert!(get(&c, &pod.host, port).await.is_err());
    }

    #[tokio::test]
    async fn tls_failures_are_told_apart_from_network_failures() {
        // Wrong CA on either side, an expired certificate, a refused client certificate.
        let (mine, theirs) = (ca(), ca());
        let foreign = theirs.issue_pod(Uuid::new_v4()).unwrap();
        let port = server(&foreign, theirs.ca_pem()).await;
        let c = mine.client_for(&route(&foreign.host), port).unwrap();
        let e = get(&c, &foreign.host, port).await.unwrap_err();
        assert!(is_tls_failure(&e), "{e:?}");

        let pod = mine.issue_pod(Uuid::new_v4()).unwrap();
        let port = server(&pod, theirs.ca_pem()).await;
        let c = mine.client_for(&route(&pod.host), port).unwrap();
        let e = get(&c, &pod.host, port).await.unwrap_err();
        assert!(is_tls_failure(&e), "{e:?}");

        let old = DbtCa::generate(chrono::Duration::hours(-1)).unwrap();
        let pod = old.issue_pod(Uuid::new_v4()).unwrap();
        let port = server(&pod, old.ca_pem()).await;
        let c = old.client_for(&route(&pod.host), port).unwrap();
        let e = get(&c, &pod.host, port).await.unwrap_err();
        assert!(is_tls_failure(&e), "{e:?}");

        // A pod that answers plain HTTP to a TLS client.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });
        let host = host_for(Uuid::new_v4());
        let c = mine.client_for(&route(&host), port).unwrap();
        let e = get(&c, &host, port).await.unwrap_err();
        assert!(is_tls_failure(&e), "{e:?}");

        // The peer hangs up at once: a network failure, not a TLS one. The listener stays alive
        // so no other test can bind the port in between.
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((s, _)) = closed.accept().await {
                drop(s);
            }
        });
        let c = mine.client_for(&route(&host), port).unwrap();
        let e = get(&c, &host, port).await.unwrap_err();
        assert!(e.is_connect() && !is_tls_failure(&e), "{e:?}");
    }

    /// #1188: ECONNREFUSED (a port nobody listens on) is a network failure, never a TLS one,
    /// while a real TLS refusal on a live port still is.
    #[tokio::test]
    async fn a_refused_connection_is_not_a_tls_failure_but_a_real_tls_refusal_is() {
        let (mine, theirs) = (ca(), ca());
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let host = host_for(Uuid::new_v4());
        let c = mine.client_for(&route(&host), port).unwrap();
        let e = get(&c, &host, port).await.unwrap_err();
        assert!(e.is_connect(), "{e:?}");
        assert!(!is_tls_failure(&e), "{e:?}");

        let foreign = theirs.issue_pod(Uuid::new_v4()).unwrap();
        let port = server(&foreign, theirs.ca_pem()).await;
        let c = mine.client_for(&route(&foreign.host), port).unwrap();
        let e = get(&c, &foreign.host, port).await.unwrap_err();
        assert!(is_tls_failure(&e), "{e:?}");
    }

    #[tokio::test]
    async fn a_rotation_anchor_lets_old_and_new_pods_talk_to_egret() {
        // Phase 1: egret still signs with `old`, `new` is the anchor: a pod started now trusts both.
        let (old_c, old_k) = DbtCa::generate_material().unwrap();
        let (new_c, new_k) = DbtCa::generate_material().unwrap();
        let ttl = chrono::Duration::hours(72);
        let phase1 = DbtCa::from_pem(&old_c, &old_k, Some(new_c.clone()), ttl).unwrap();
        let pod = phase1.issue_pod(Uuid::new_v4()).unwrap();
        assert_eq!(pod.ca_pem.matches("BEGIN CERTIFICATE").count(), 2);
        let port = server(&pod, &pod.ca_pem).await;
        // Phase 2: egret switches to `new` (anchor `old`): it still reaches the phase-1 pod,
        // whose certificate comes from `old` and whose client trust includes `new`.
        let phase2 = DbtCa::from_pem(&new_c, &new_k, Some(old_c), ttl).unwrap();
        let c = phase2.client_for(&route(&pod.host), port).unwrap();
        assert_eq!(get(&c, &pod.host, port).await.unwrap(), "ok");
    }

    #[test]
    fn the_ca_and_certificates_carry_what_strict_verifiers_need() {
        let ca = ca();
        let (_, parsed) = x509_parser::pem::parse_x509_pem(ca.ca_pem().as_bytes()).unwrap();
        let cert = parsed.parse_x509().unwrap();
        assert!(cert.basic_constraints().unwrap().unwrap().value.ca);
        assert!(cert.key_usage().unwrap().unwrap().value.key_cert_sign());
        assert!(!cert.subject().to_string().is_empty());

        let pod = ca.issue_pod(Uuid::nil()).unwrap();
        assert_eq!(
            pod.host,
            "dbt-s-00000000000000000000000000000000.dbt.egret.internal"
        );
        let (_, p) = x509_parser::pem::parse_x509_pem(pod.cert_pem.as_bytes()).unwrap();
        let leaf = p.parse_x509().unwrap();
        let eku = leaf.extended_key_usage().unwrap().unwrap().value;
        assert!(eku.server_auth && !eku.client_auth);
        // Strict verifiers (Python 3.13+) refuse a leaf without an authority key identifier.
        assert!(leaf.extensions().iter().any(|e| matches!(
            e.parsed_extension(),
            x509_parser::extensions::ParsedExtension::AuthorityKeyIdentifier(_)
        )));
        assert!(leaf.verify_signature(Some(cert.public_key())).is_ok());
    }

    #[test]
    fn a_ca_survives_a_pem_round_trip_and_a_missing_file_fails_loudly() {
        let (c, k) = DbtCa::generate_material().unwrap();
        let again = DbtCa::from_pem(&c, &k, None, chrono::Duration::hours(1)).unwrap();
        assert!(again.issue_pod(Uuid::new_v4()).is_ok());

        let mut cfg = DbtTlsConfig::default();
        assert!(DbtCa::from_config(&cfg).unwrap().is_none());
        cfg.mode = "required".into();
        cfg.ca_cert_file = "/nonexistent/ca.pem".into();
        cfg.ca_key_file = "/nonexistent/ca.key".into();
        assert!(DbtCa::from_config(&cfg).is_err());
        cfg.mode = "auto".into();
        assert!(DbtCa::from_config(&cfg).unwrap().is_some());
    }

    #[test]
    fn a_client_built_late_in_the_identitys_life_still_outlives_a_pod_certificate() {
        // The identity is reused for one `ttl` after it is made and a Runtime keeps the client for
        // its pod's whole life (up to `ttl`): so it must be valid for at least two `ttl`.
        let ca = ca();
        let pem = ca.client_identity().unwrap();
        let (_, p) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).unwrap();
        let end = p.parse_x509().unwrap().validity().not_after.timestamp();
        let need = (Utc::now() + ca.ttl * 2).timestamp() - 60;
        assert!(
            end >= need,
            "client certificate lives only {}h",
            (end - Utc::now().timestamp()) / 3600
        );
    }

    #[test]
    fn the_private_key_never_shows_in_debug_output() {
        let pod = ca().issue_pod(Uuid::new_v4()).unwrap();
        assert!(!format!("{pod:?}").contains("PRIVATE"));
    }
}
