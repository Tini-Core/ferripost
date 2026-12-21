//! Zero-TOCTOU TOFU pinning via `rustls` `ServerCertVerifier`

//!
//! `PinningLoopbackVerifier` implements BOTH `crate::LoopbackTlsVerifier`
//! AND `rustls::client::danger::ServerCertVerifier` so loopback TLS
//! certificate SHA-256 pinning (Proton Bridge) runs directly inside the real
//! TLS handshake with ZERO separate probe socket and ZERO TOCTOU window.
//!
//! Hardening (review 2 #15):
//! - `install_hybrid_tls_provider()` installs the `aws_lc_rs` default
//!   provider process-wide (idempotent via `Once`) so `X25519MLKEM768`
//!   hybrid post-quantum key exchange is offered FIRST on all rustls
//!   clients — not ring's classical-only fallback.
//! - The pin store is fallible and atomic: `compare_or_install` serializes
//!   competing first contacts so two racing TOFU recordings cannot both win.
//! - The dialer binds and checks the ACTUAL connected peer
//!   `SocketAddr::ip().is_loopback()` BEFORE the TLS handshake — never
//!   trusting the hostname alone.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use ferripost_core::{AccountId, AppError, Sha256Fingerprint};
use ferripost_db::DbHandle;
use ferripost_db::aux_tables;
use rusqlite::{OptionalExtension, params};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use sha2::{Digest, Sha256};

pub use ferripost_core::{
    default_provider_kx_groups, ensure_hybrid_tls_provider, install_hybrid_tls_provider,
};

/// Error returned when a TLS certificate pin does not match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinMismatchError {
    pub host: String,
    pub port: u16,
}

impl fmt::Display for PinMismatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "TLS certificate pin mismatch for {}:{} — the certificate changed or another process is impersonating the bridge",
            self.host, self.port
        )
    }
}

impl std::error::Error for PinMismatchError {}

/// The decision returned by an atomic pin-store compare-or-install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinDecision {
    /// An existing pin matched the presented fingerprint.
    Match,
    /// No pin existed; this call atomically installed the first-trust pin.
    Installed,
    /// A different pin already exists — the presented fingerprint is rejected.
    Mismatch,
}

/// Fallible, atomic TOFU pin store.
///
/// Unlike the old infallible split `lookup`/`record` pair, `compare_or_install`
/// is a SINGLE atomic operation: two competing first contacts serialize on the
/// store's internal lock and exactly one wins the install. Persistence
/// failures are returned as errors — a pin that cannot be persisted MUST
/// reject the connection (fail closed).
pub trait PinStore: Send + Sync {
    /// Atomically compare the presented fingerprint against any stored pin,
    /// installing it on first trust. Returns the decision or a persistence
    /// error.
    fn compare_or_install(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
        fingerprint: Sha256Fingerprint,
    ) -> Result<PinDecision, AppError>;
    /// Look up the stored pin without modifying state.
    fn lookup(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
    ) -> Result<Option<Sha256Fingerprint>, AppError>;
    /// Clear all pins for an account (user re-entered credentials).
    fn clear(&self, account: AccountId) -> Result<(), AppError>;
}

/// In-memory pin store for tests and ephemeral use. The mutex serializes
/// `compare_or_install` so competing first contacts resolve atomically.
#[derive(Default)]
pub struct MemoryPinStore {
    pins: std::sync::Mutex<std::collections::HashMap<(i64, String, u16), Sha256Fingerprint>>,
}

impl MemoryPinStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl PinStore for MemoryPinStore {
    fn compare_or_install(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
        fingerprint: Sha256Fingerprint,
    ) -> Result<PinDecision, AppError> {
        let key = (account.0.get(), host.to_ascii_lowercase(), port);
        let mut pins = self.pins.lock().map_err(|_| AppError::Unavailable)?;
        match pins.get(&key) {
            Some(pinned) if *pinned == fingerprint => Ok(PinDecision::Match),
            Some(_) => Ok(PinDecision::Mismatch),
            None => {
                pins.insert(key, fingerprint);
                Ok(PinDecision::Installed)
            }
        }
    }

    fn lookup(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
    ) -> Result<Option<Sha256Fingerprint>, AppError> {
        let key = (account.0.get(), host.to_ascii_lowercase(), port);
        let pins = self.pins.lock().map_err(|_| AppError::Unavailable)?;
        Ok(pins.get(&key).copied())
    }

    fn clear(&self, account: AccountId) -> Result<(), AppError> {
        let mut pins = self.pins.lock().map_err(|_| AppError::Unavailable)?;
        pins.retain(|(a, _, _), _| *a != account.0.get());
        Ok(())
    }
}

/// Durable SQLite-backed TOFU pin store over [`DbHandle`] (keeping
/// `user_version = 56` via [`aux_tables::ensure_tofu_pins_table`]).
///
/// Competing first contacts serialize cleanly inside `DbHandle::write`, so
/// pins survive application restarts and TOFU never re-trusts silently on
/// relaunch.
pub struct SqlitePinStore {
    db: Arc<DbHandle>,
}

impl fmt::Debug for SqlitePinStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqlitePinStore").finish_non_exhaustive()
    }
}

impl SqlitePinStore {
    pub fn new(db: Arc<DbHandle>) -> Result<Self, AppError> {
        db.write_err(|tx| aux_tables::ensure_tofu_pins_table(tx))
            .map_err(AppError::from)?;
        Ok(Self { db })
    }
}

impl PinStore for SqlitePinStore {
    fn compare_or_install(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
        fingerprint: Sha256Fingerprint,
    ) -> Result<PinDecision, AppError> {
        let host = host.to_ascii_lowercase();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.db
            .write_err(|tx| {
                aux_tables::ensure_tofu_pins_table(tx)?;
                let existing: Option<Vec<u8>> = tx
                    .query_row(
                        "SELECT fingerprint FROM tofu_pins
                          WHERE account_id = ?1 AND host = ?2 AND port = ?3",
                        params![account.0.get(), host, i64::from(port)],
                        |r| r.get(0),
                    )
                    .optional()?;
                match existing {
                    Some(bytes) if bytes.as_slice() == fingerprint.0.as_slice() => {
                        Ok::<_, ferripost_db::DbError>(PinDecision::Match)
                    }
                    Some(_) => Ok(PinDecision::Mismatch),
                    None => {
                        tx.execute(
                            "INSERT INTO tofu_pins (account_id, host, port, fingerprint, created_at)
                             VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![
                                account.0.get(),
                                host,
                                i64::from(port),
                                fingerprint.0.as_slice(),
                                now_ms
                            ],
                        )?;
                        Ok(PinDecision::Installed)
                    }
                }
            })
            .map_err(AppError::from)
    }

    fn lookup(
        &self,
        account: AccountId,
        host: &str,
        port: u16,
    ) -> Result<Option<Sha256Fingerprint>, AppError> {
        let host = host.to_ascii_lowercase();
        self.db
            .read(|conn| {
                let bytes: Option<Vec<u8>> = conn
                    .query_row(
                        "SELECT fingerprint FROM tofu_pins
                          WHERE account_id = ?1 AND host = ?2 AND port = ?3",
                        params![account.0.get(), host, i64::from(port)],
                        |r| r.get(0),
                    )
                    .optional()?;
                Ok(bytes.and_then(|b| {
                    let arr: [u8; 32] = b.try_into().ok()?;
                    Some(Sha256Fingerprint(arr))
                }))
            })
            .map_err(AppError::from)
    }

    fn clear(&self, account: AccountId) -> Result<(), AppError> {
        self.db
            .write(|tx| {
                tx.execute(
                    "DELETE FROM tofu_pins WHERE account_id = ?1",
                    params![account.0.get()],
                )?;
                Ok(())
            })
            .map_err(AppError::from)
    }
}

/// Compute the SHA-256 fingerprint of a DER certificate.
pub fn certificate_fingerprint(cert: &CertificateDer<'_>) -> Sha256Fingerprint {
    let digest = Sha256::digest(cert.as_ref());
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest);
    Sha256Fingerprint(bytes)
}

/// Validate that a connected peer socket address is genuinely loopback.
///
/// This check runs in the DIALER before the TLS handshake — the hostname
/// alone is never trusted, because a loopback hostname can resolve (via DNS
/// rebinding or a hostile resolver) to a non-loopback address.
pub fn ensure_loopback_peer(peer: &SocketAddr) -> Result<(), AppError> {
    if peer.ip().is_loopback() {
        Ok(())
    } else {
        Err(AppError::PolicyDenied)
    }
}

/// TOFU pinning verifier for loopback TLS connections (Proton Bridge & co.).
///
/// Implements `rustls::client::danger::ServerCertVerifier` so pinning runs
/// inside the real TLS handshake — no separate probe socket, no TOCTOU.
pub struct PinningLoopbackVerifier {
    account: AccountId,
    host: String,
    port: u16,
    store: Arc<dyn PinStore>,
}

impl fmt::Debug for PinningLoopbackVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinningLoopbackVerifier")
            .field("account", &self.account)
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl PinningLoopbackVerifier {
    pub fn new(account: AccountId, host: String, port: u16, store: Arc<dyn PinStore>) -> Self {
        Self {
            account,
            host,
            port,
            store,
        }
    }

    /// Verify a peer IP + fingerprint against the pin store (the
    /// `crate::LoopbackTlsVerifier` contract). Uses the atomic
    /// compare-or-install so competing first contacts cannot both win, and
    /// propagates persistence failures as connection rejections.
    pub fn verify_peer(
        &self,
        peer: IpAddr,
        fingerprint: Sha256Fingerprint,
    ) -> Result<(), AppError> {
        <Self as crate::LoopbackTlsVerifier>::verify(self, self.account, peer, fingerprint)
    }

    fn check_pin(&self, fingerprint: Sha256Fingerprint) -> Result<(), TlsError> {
        match self
            .store
            .compare_or_install(self.account, &self.host, self.port, fingerprint)
        {
            Ok(PinDecision::Match) | Ok(PinDecision::Installed) => Ok(()),
            Ok(PinDecision::Mismatch) => Err(TlsError::General(format!(
                "pin mismatch for {}:{}",
                self.host, self.port
            ))),
            Err(_) => Err(TlsError::General(
                "pin store persistence failure".to_owned(),
            )),
        }
    }
}

impl crate::LoopbackTlsVerifier for PinningLoopbackVerifier {
    fn verify(
        &self,
        account: AccountId,
        peer: IpAddr,
        fingerprint: Sha256Fingerprint,
    ) -> Result<(), AppError> {
        if account != self.account {
            return Err(AppError::PolicyDenied);
        }
        // Reject ANY non-loopback peer.
        if !peer.is_loopback() {
            return Err(AppError::PolicyDenied);
        }
        match self
            .store
            .compare_or_install(account, &self.host, self.port, fingerprint)
        {
            Ok(PinDecision::Match) | Ok(PinDecision::Installed) => Ok(()),
            Ok(PinDecision::Mismatch) => Err(AppError::PolicyDenied),
            Err(e) => Err(e),
        }
    }
}

impl ServerCertVerifier for PinningLoopbackVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        // Reject non-loopback server names outright.
        let name_str = match server_name {
            ServerName::DnsName(dns) => dns.as_ref().to_ascii_lowercase(),
            ServerName::IpAddress(ip) => {
                let std_ip: std::net::IpAddr = (*ip).into();
                if !std_ip.is_loopback() {
                    return Err(TlsError::General("non-loopback IP rejected".to_owned()));
                }
                std_ip.to_string()
            }
            _ => return Err(TlsError::General("unsupported server name".to_owned())),
        };
        if !ferripost_core::is_loopback_host(&name_str) {
            return Err(TlsError::General(format!(
                "non-loopback host rejected: {name_str}"
            )));
        }
        let fingerprint = certificate_fingerprint(end_entity);
        self.check_pin(fingerprint)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn account() -> AccountId {
        AccountId::try_from(1).expect("id")
    }

    #[test]
    fn hybrid_provider_lists_x25519_mlkem768_first() {
        install_hybrid_tls_provider();
        let groups = default_provider_kx_groups();
        assert!(!groups.is_empty(), "provider must be installed");
        let first_name = format!("{:?}", groups[0].name());
        assert!(
            first_name.contains("X25519MLKEM768") || first_name.contains("MLKEM"),
            "first kx group must be hybrid PQ, got: {first_name}"
        );
    }

    #[test]
    fn install_is_idempotent() {
        install_hybrid_tls_provider();
        install_hybrid_tls_provider();
        install_hybrid_tls_provider();
        assert!(!default_provider_kx_groups().is_empty());
    }

    #[test]
    fn rejects_non_loopback_ip() {
        let store = Arc::new(MemoryPinStore::new());
        let verifier = PinningLoopbackVerifier::new(account(), "localhost".to_owned(), 993, store);
        let fp = Sha256Fingerprint([0u8; 32]);
        assert!(
            verifier
                .verify_peer(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)), fp)
                .is_err()
        );
        assert!(
            verifier
                .verify_peer(
                    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
                    fp
                )
                .is_err()
        );
    }

    #[test]
    fn rejects_loopback_hostname_resolving_to_non_loopback_ip() {
        // A loopback hostname whose DNS resolves to a non-loopback address
        // must be rejected at the dialer, before any TLS handshake.
        let non_loopback: SocketAddr = "192.168.1.1:993".parse().expect("addr");
        assert!(ensure_loopback_peer(&non_loopback).is_err());
        let loopback: SocketAddr = "127.0.0.1:993".parse().expect("addr");
        assert!(ensure_loopback_peer(&loopback).is_ok());
        let loopback6: SocketAddr = "[::1]:993".parse().expect("addr");
        assert!(ensure_loopback_peer(&loopback6).is_ok());
    }

    #[test]
    fn accepts_loopback_with_tofu_then_enforces_pin() {
        let store = Arc::new(MemoryPinStore::new());
        let verifier =
            PinningLoopbackVerifier::new(account(), "127.0.0.1".to_owned(), 993, store.clone());
        let fp1 = Sha256Fingerprint([1u8; 32]);
        let fp2 = Sha256Fingerprint([2u8; 32]);
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);

        assert!(verifier.verify_peer(loopback, fp1).is_ok());
        assert!(verifier.verify_peer(loopback, fp1).is_ok());
        assert!(verifier.verify_peer(loopback, fp2).is_err());
    }

    #[test]
    fn competing_first_pins_resolve_atomically() {
        // Two threads racing to install the first pin for the same
        // (account, host, port): exactly one wins, the other sees Mismatch.
        let store = Arc::new(MemoryPinStore::new());
        let fp_a = Sha256Fingerprint([0xAA; 32]);
        let fp_b = Sha256Fingerprint([0xBB; 32]);

        let store_a = Arc::clone(&store);
        let store_b = Arc::clone(&store);
        let handle_a = std::thread::spawn(move || {
            store_a.compare_or_install(account(), "localhost", 993, fp_a)
        });
        let handle_b = std::thread::spawn(move || {
            store_b.compare_or_install(account(), "localhost", 993, fp_b)
        });

        let result_a = handle_a.join().expect("join a").expect("decision a");
        let result_b = handle_b.join().expect("join b").expect("decision b");

        // Exactly one Installed, and the other is either Match (same fp —
        // impossible here since fps differ) or Mismatch.
        let decisions = [result_a, result_b];
        let installed = decisions
            .iter()
            .filter(|d| **d == PinDecision::Installed)
            .count();
        let mismatched = decisions
            .iter()
            .filter(|d| **d == PinDecision::Mismatch)
            .count();
        assert_eq!(installed, 1, "exactly one first-contact install wins");
        assert_eq!(mismatched, 1, "the loser sees a mismatch");
    }

    /// A pin store whose persistence always fails — connections must be
    /// rejected (fail closed), never accepted without a durable pin.
    struct FailingPinStore;

    impl PinStore for FailingPinStore {
        fn compare_or_install(
            &self,
            _account: AccountId,
            _host: &str,
            _port: u16,
            _fingerprint: Sha256Fingerprint,
        ) -> Result<PinDecision, AppError> {
            Err(AppError::Unavailable)
        }
        fn lookup(
            &self,
            _account: AccountId,
            _host: &str,
            _port: u16,
        ) -> Result<Option<Sha256Fingerprint>, AppError> {
            Err(AppError::Unavailable)
        }
        fn clear(&self, _account: AccountId) -> Result<(), AppError> {
            Err(AppError::Unavailable)
        }
    }

    #[test]
    fn persistence_failure_rejects_connection() {
        let store = Arc::new(FailingPinStore);
        let verifier = PinningLoopbackVerifier::new(account(), "localhost".to_owned(), 993, store);
        let fp = Sha256Fingerprint([7u8; 32]);
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(
            verifier.verify_peer(loopback, fp).is_err(),
            "persistence failure must reject the connection"
        );
    }

    #[test]
    fn clear_removes_pins() {
        let store = Arc::new(MemoryPinStore::new());
        let verifier =
            PinningLoopbackVerifier::new(account(), "localhost".to_owned(), 993, store.clone());
        let fp = Sha256Fingerprint([3u8; 32]);
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(verifier.verify_peer(loopback, fp).is_ok());
        store.clear(account()).expect("clear");
        let fp_new = Sha256Fingerprint([4u8; 32]);
        assert!(verifier.verify_peer(loopback, fp_new).is_ok());
    }

    #[test]
    fn fingerprint_is_sha256_of_der() {
        let der = CertificateDer::from(vec![0xAB; 64]);
        let fp = certificate_fingerprint(&der);
        let expected = Sha256::digest([0xAB; 64]);
        assert_eq!(fp.0, <[u8; 32]>::from(expected));
    }

    #[test]
    fn sqlite_pin_store_survives_restart_and_detects_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("pins.sqlite");
        let key = ferripost_db::DbKey::default();
        let fp1 = Sha256Fingerprint([0x11; 32]);
        let fp2 = Sha256Fingerprint([0x22; 32]);

        {
            let db = Arc::new(DbHandle::open(&db_path, key.clone()).expect("db"));
            let store = SqlitePinStore::new(db).expect("store");
            assert_eq!(
                store
                    .compare_or_install(account(), "localhost", 1143, fp1)
                    .expect("install"),
                PinDecision::Installed
            );
        }

        // Reopen fresh DbHandle + SqlitePinStore: pin MUST persist across restart.
        let db2 = Arc::new(DbHandle::open(&db_path, key).expect("reopen"));
        let store2 = SqlitePinStore::new(db2).expect("store2");
        assert!(store2.lookup(account(), "LOCALHOST", 1143).expect("lookup") == Some(fp1));
        assert_eq!(
            store2
                .compare_or_install(account(), "localhost", 1143, fp1)
                .expect("match"),
            PinDecision::Match
        );
        assert_eq!(
            store2
                .compare_or_install(account(), "localhost", 1143, fp2)
                .expect("mismatch"),
            PinDecision::Mismatch
        );
        store2.clear(account()).expect("clear");
        assert_eq!(
            store2
                .compare_or_install(account(), "localhost", 1143, fp2)
                .expect("reinstall"),
            PinDecision::Installed
        );
    }
}
