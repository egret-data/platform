//! Signed session tokens for Egret Sheets (spec S1-8): workbook, tab, viewer,
//! saved doc version, pinned Iceberg snapshot ids and an 8 h expiry.
//!
//! Wire form: `v1.<base64url(json claims)>.<base64url(HMAC-SHA256)>`, the MAC
//! taken over `v1.<payload>` with a key derived from `security.secret_key`. The
//! MAC is checked (constant time) before the payload is parsed, so nothing an
//! attacker writes into the payload is ever interpreted unsigned.

use std::collections::BTreeMap;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::dto::SheetTab;

type HmacSha256 = Hmac<Sha256>;

/// Session lifetime (spec S1-8: 8 h).
pub const SESSION_TTL_SECS: i64 = 8 * 60 * 60;

/// Claims format version carried in the payload and the token prefix.
const TOKEN_VERSION: u8 = 1;
const TOKEN_PREFIX: &str = "v1";
/// Of the key undo steps are sealed with; no session token starts like this.
const UNDO_KEY_LABEL: &str = "undo-key-v1";
const NONCE_BYTES: usize = 12;
/// Domain label so this key never equals a key derived for another feature.
const KEY_LABEL: &[u8] = b"egret-sheets-session-v1";
/// Upper bound on an accepted token; anything longer is refused unparsed.
const MAX_TOKEN_LEN: usize = 16 * 1024;

/// Derive the sheets-specific signing key from `security.secret_key`.
pub fn derive_key(secret: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret).expect("hmac takes any key length");
    mac.update(KEY_LABEL);
    mac.finalize().into_bytes().into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionClaims {
    pub v: u8,
    pub wb: Uuid,
    pub tab: String,
    pub usr: Uuid,
    /// Saved workbook version whose tab doc (sort, filters) the session reads.
    pub ver: i64,
    pub snaps: BTreeMap<String, i64>,
    pub iat: i64,
    pub exp: i64,
    /// [`tab_fingerprint`] of the tab at open. The doc row for `ver` can be
    /// rewritten in place (same author, same version); a window whose tab no
    /// longer matches answers `session_expired`. Absent in a token → empty,
    /// which no fingerprint equals.
    #[serde(default)]
    pub th: String,
}

/// Hash of what a session reads from its tab: source, sort and filters.
pub fn tab_fingerprint(tab: &SheetTab) -> String {
    let bytes =
        serde_json::to_vec(&(&tab.source, &tab.sort, &tab.filters)).expect("tab parts serialize");
    hex::encode(&Sha256::digest(bytes)[..16])
}

impl SessionClaims {
    pub fn new(
        wb: Uuid,
        tab: String,
        usr: Uuid,
        ver: i64,
        snaps: BTreeMap<String, i64>,
        now: DateTime<Utc>,
    ) -> Self {
        let iat = now.timestamp();
        Self {
            v: TOKEN_VERSION,
            wb,
            tab,
            usr,
            ver,
            snaps,
            iat,
            exp: iat + SESSION_TTL_SECS,
            th: String::new(),
        }
    }

    /// Bind the session to `tab`'s source, sort and filters.
    pub fn for_tab(mut self, tab: &SheetTab) -> Self {
        self.th = tab_fingerprint(tab);
        self
    }

    /// Whether `tab` (read from the doc at `ver`) is still the tab this session opened.
    pub fn matches_tab(&self, tab: &SheetTab) -> bool {
        self.th == tab_fingerprint(tab)
    }

    pub fn issued_at(&self) -> DateTime<Utc> {
        DateTime::from_timestamp(self.iat, 0).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// Malformed, tampered, signed with another key, or for another workbook/tab.
    Invalid,
    /// Valid signature, past `exp`.
    Expired,
    /// Valid signature, issued to another viewer.
    WrongViewer,
}

#[derive(Clone)]
pub struct SessionSigner {
    key: [u8; 32],
}

impl std::fmt::Debug for SessionSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionSigner(..)")
    }
}

fn undo_of(wb: Uuid, usr: Uuid, tab: &str) -> String {
    serde_json::to_string(&(wb, usr, tab)).expect("ids serialize")
}

impl SessionSigner {
    pub fn new(secret: &[u8]) -> Self {
        Self::from_key(derive_key(secret))
    }

    pub fn from_key(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// The server's sheets key, for other keyed hashes with a label of their own.
    pub(crate) fn key(&self) -> [u8; 32] {
        self.key
    }

    fn mac(&self, signed: &str) -> HmacSha256 {
        let mut mac =
            <HmacSha256 as Mac>::new_from_slice(&self.key).expect("hmac takes any key length");
        mac.update(signed.as_bytes());
        mac
    }

    pub fn encode(&self, claims: &SessionClaims) -> String {
        let payload = B64.encode(serde_json::to_vec(claims).expect("claims serialize"));
        let signed = format!("{TOKEN_PREFIX}.{payload}");
        let sig = B64.encode(self.mac(&signed).finalize().into_bytes());
        format!("{signed}.{sig}")
    }

    /// Verify the MAC, then parse the claims. Does not check expiry or binding.
    pub fn decode(&self, token: &str) -> Result<SessionClaims, SessionError> {
        if token.len() > MAX_TOKEN_LEN {
            return Err(SessionError::Invalid);
        }
        let mut parts = token.split('.');
        let (Some(prefix), Some(payload), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(SessionError::Invalid);
        };
        if prefix != TOKEN_PREFIX {
            return Err(SessionError::Invalid);
        }
        let sig = B64.decode(sig).map_err(|_| SessionError::Invalid)?;
        let signed = &token[..prefix.len() + 1 + payload.len()];
        self.mac(signed)
            .verify_slice(&sig)
            .map_err(|_| SessionError::Invalid)?;
        let bytes = B64.decode(payload).map_err(|_| SessionError::Invalid)?;
        let claims: SessionClaims =
            serde_json::from_slice(&bytes).map_err(|_| SessionError::Invalid)?;
        if claims.v != TOKEN_VERSION {
            return Err(SessionError::Invalid);
        }
        Ok(claims)
    }

    fn undo_cipher(&self) -> Aes256Gcm {
        let key = self.mac(UNDO_KEY_LABEL).finalize().into_bytes();
        Aes256Gcm::new(&key)
    }

    /// `text`, an undo step of `usr` on sheet `tab`, for the client to keep: it cannot be read
    /// or changed, and [`Self::open_undo`] gives it back for the same three only.
    pub fn seal_undo(&self, wb: Uuid, usr: Uuid, tab: &str, text: &str) -> String {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let of = undo_of(wb, usr, tab);
        let msg = Payload {
            msg: text.as_bytes(),
            aad: of.as_bytes(),
        };
        let sealed = self.undo_cipher().encrypt(&nonce, msg);
        let sealed = sealed.expect("a short text encrypts");
        B64.encode([nonce.as_slice(), &sealed].concat())
    }

    pub fn open_undo(&self, seal: &str, wb: Uuid, usr: Uuid, tab: &str) -> Option<String> {
        let bytes = B64.decode(seal).ok()?;
        let (nonce, sealed) = bytes.split_first_chunk::<NONCE_BYTES>()?;
        let of = undo_of(wb, usr, tab);
        let msg = Payload {
            msg: sealed,
            aad: of.as_bytes(),
        };
        let text = self.undo_cipher().decrypt(&Nonce::from(*nonce), msg);
        String::from_utf8(text.ok()?).ok()
    }

    /// Decode and check the token is for this workbook, tab and viewer and not expired.
    pub fn validate(
        &self,
        token: &str,
        wb: Uuid,
        tab: &str,
        usr: Uuid,
        now: DateTime<Utc>,
    ) -> Result<SessionClaims, SessionError> {
        let claims = self.decode(token)?;
        if claims.wb != wb || claims.tab != tab {
            return Err(SessionError::Invalid);
        }
        if claims.usr != usr {
            return Err(SessionError::WrongViewer);
        }
        if now.timestamp() >= claims.exp {
            return Err(SessionError::Expired);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap()
    }

    fn claims(at: DateTime<Utc>) -> SessionClaims {
        let mut snaps = BTreeMap::new();
        snaps.insert("iceberg.sales.orders".to_string(), 42_i64);
        SessionClaims::new(
            Uuid::from_u128(1),
            "t1".into(),
            Uuid::from_u128(7),
            3,
            snaps,
            at,
        )
    }

    fn signer() -> SessionSigner {
        SessionSigner::new(b"test-secret-key")
    }

    #[test]
    fn hmac_round_trip_and_eight_hour_expiry() {
        let signer = signer();
        let c = claims(now());
        assert_eq!(c.exp - c.iat, SESSION_TTL_SECS);
        assert_eq!(c.issued_at(), now());
        let token = signer.encode(&c);
        assert_eq!(signer.decode(&token).unwrap(), c);
        assert_eq!(
            signer.validate(&token, c.wb, "t1", c.usr, now()).unwrap(),
            c
        );
    }

    #[test]
    fn tampered_tokens_are_invalid() {
        let signer = signer();
        let token = signer.encode(&claims(now()));
        let mut bytes = token.clone().into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        assert_eq!(signer.decode(&tampered), Err(SessionError::Invalid));
        assert_eq!(signer.decode("not-a-token"), Err(SessionError::Invalid));
        assert_eq!(signer.decode(""), Err(SessionError::Invalid));
        let other_key = SessionSigner::new(b"another-secret");
        assert_eq!(other_key.decode(&token), Err(SessionError::Invalid));
    }

    #[test]
    fn another_viewer_is_refused() {
        let signer = signer();
        let c = claims(now());
        let token = signer.encode(&c);
        let other = Uuid::from_u128(99);
        assert_eq!(
            signer.validate(&token, c.wb, "t1", other, now()),
            Err(SessionError::WrongViewer)
        );
    }

    #[test]
    fn a_token_for_another_workbook_or_tab_is_invalid() {
        let signer = signer();
        let c = claims(now());
        let token = signer.encode(&c);
        assert_eq!(
            signer.validate(&token, Uuid::from_u128(2), "t1", c.usr, now()),
            Err(SessionError::Invalid)
        );
        assert_eq!(
            signer.validate(&token, c.wb, "t2", c.usr, now()),
            Err(SessionError::Invalid)
        );
    }

    #[test]
    fn expired_token_is_expired() {
        let signer = signer();
        let c = claims(now());
        let token = signer.encode(&c);
        let later = now() + chrono::Duration::seconds(SESSION_TTL_SECS + 1);
        assert_eq!(
            signer.validate(&token, c.wb, "t1", c.usr, later),
            Err(SessionError::Expired)
        );
    }

    #[test]
    fn derived_key_is_secret_bound_and_labelled() {
        assert_eq!(derive_key(b"a"), derive_key(b"a"));
        assert_ne!(derive_key(b"a"), derive_key(b"b"));
        // The label matters: the key is not the bare HMAC of the secret over nothing.
        let mut bare = <HmacSha256 as Mac>::new_from_slice(b"a").unwrap();
        bare.update(b"");
        let bare: [u8; 32] = bare.finalize().into_bytes().into();
        assert_ne!(derive_key(b"a"), bare);
    }

    #[test]
    fn expiry_boundary_is_exclusive() {
        let signer = signer();
        let c = claims(now());
        let token = signer.encode(&c);
        let just_before = now() + chrono::Duration::seconds(SESSION_TTL_SECS - 1);
        assert!(signer
            .validate(&token, c.wb, "t1", c.usr, just_before)
            .is_ok());
        let at = now() + chrono::Duration::seconds(SESSION_TTL_SECS);
        assert_eq!(
            signer.validate(&token, c.wb, "t1", c.usr, at),
            Err(SessionError::Expired)
        );
    }

    #[test]
    fn a_re_signed_payload_edit_needs_the_key() {
        // Swap the payload for one naming another viewer, keep the old MAC.
        let signer = signer();
        let c = claims(now());
        let token = signer.encode(&c);
        let mut forged = c.clone();
        forged.usr = Uuid::from_u128(99);
        let forged_tok = signer.encode(&forged);
        let (_, sig) = token.rsplit_once('.').unwrap();
        let (forged_signed, _) = forged_tok.rsplit_once('.').unwrap();
        let spliced = format!("{forged_signed}.{sig}");
        assert_eq!(signer.decode(&spliced), Err(SessionError::Invalid));
        // Extra segments and other prefixes are refused.
        assert_eq!(
            signer.decode(&format!("{token}.x")),
            Err(SessionError::Invalid)
        );
        let v2 = token.replacen("v1.", "v2.", 1);
        assert_eq!(signer.decode(&v2), Err(SessionError::Invalid));
        assert_eq!(
            signer.decode(&"A".repeat(MAX_TOKEN_LEN + 1)),
            Err(SessionError::Invalid)
        );
    }

    fn tab(table: &str, sort: serde_json::Value) -> SheetTab {
        serde_json::from_value(serde_json::json!({
            "key": "t1", "name": "Orders", "kind": "data",
            "source": { "type": "table", "database_id": Uuid::from_u128(9),
                        "catalog": "iceberg", "schema": "sales", "table": table },
            "sort": sort,
        }))
        .unwrap()
    }

    #[test]
    fn the_session_binds_source_sort_and_filters_and_a_token_without_one_never_matches() {
        let orders = tab("orders", serde_json::json!([]));
        let bound = claims(now()).for_tab(&orders);
        assert!(bound.matches_tab(&orders));
        let mut renamed = orders.clone();
        renamed.name = "Renamed".into();
        assert!(
            bound.matches_tab(&renamed),
            "the name is not part of the session"
        );
        assert!(!bound.matches_tab(&tab("lineitem", serde_json::json!([]))));
        assert!(!bound.matches_tab(&tab(
            "orders",
            serde_json::json!([{ "column": "a", "dir": "desc" }])
        )));
        // A token issued before the field existed decodes with an empty hash.
        let s = signer();
        let old = s.decode(&s.encode(&claims(now()))).unwrap();
        assert_eq!(old.th, "");
        assert!(!old.matches_tab(&orders));
    }
}
