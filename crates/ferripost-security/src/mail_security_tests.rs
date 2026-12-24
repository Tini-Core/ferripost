use crate::smime_fixtures::FIXTURES;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use ferripost_core::{AccountId, AppError, EmailAddress, OrgPolicy};

use ferripost_db::DbHandle;
use zeroize::Zeroizing;

use crate::mail_security::*;
use crate::mime;
use crate::pgp;
use crate::pgp::keystore::{self, PgpKeyStore};
use crate::smime::{
    certstore::{self, CertStore as _},
    chain::StaticTrustRoots,
    sign,
    verify::{self, SmimeSignatureStatus},
    x509,
};
use crate::vault::MemorySecretVault;

fn now() -> SystemTime {
    FIXTURES.now
}

fn roots() -> StaticTrustRoots {
    StaticTrustRoots::from_pem(&[FIXTURES.ca_pem.as_str()]).expect("test roots")
}

/// The summary of the plan that sending uses.
fn plan_for_sending(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn crate::vault::SecretVault,
    cert_store: &dyn certstore::CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
) -> Result<OutgoingSecuritySummary, AppError> {
    let purpose = PlanPurpose::Send;
    resolve_outgoing_plan(pgp_store, vault, cert_store, input, policy, now(), purpose)
        .map(|plan| plan.summary)
}

fn protect(
    pgp_store: &dyn PgpKeyStore,
    vault: &dyn crate::vault::SecretVault,
    cert_store: &dyn certstore::CertStore,
    input: &PlanInput,
    policy: &OrgPolicy,
    mime: &[u8],
) -> Result<Vec<u8>, AppError> {
    let purpose = PlanPurpose::Send;
    let plan = resolve_outgoing_plan(pgp_store, vault, cert_store, input, policy, now(), purpose)?;
    build_protected_wire(plan, mime, now())
}

fn incoming<'a>(
    pgp_store: &'a dyn PgpKeyStore,
    vault: &'a dyn crate::vault::SecretVault,
    cert_store: &'a dyn certstore::CertStore,
    roots: &'a dyn crate::smime::chain::TrustRoots,
) -> IncomingSecurity<'a> {
    IncomingSecurity {
        pgp_store,
        vault,
        cert_store,
        trust_roots: roots,
        sender_domain_verified: false,
        now: now(),
    }
}

#[test]
fn parses_real_smime_signature_fixtures() {
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    let roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &roots);

    let detached = parse_secure_mail(FIXTURES.detached_eml.as_slice(), &context);
    let verdict = detached.verdict.expect("detached verdict");
    assert_eq!(verdict.format, SecurityFormat::Smime);
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert!(!verdict.encrypted);
    assert!(verdict.inner_mime.is_some());

    let opaque = parse_secure_mail(FIXTURES.opaque_eml.as_slice(), &context);
    let verdict = opaque.verdict.expect("opaque verdict");
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert!(String::from_utf8_lossy(&opaque.source).contains("Hallo Tim, signed with S/MIME."));
    assert!(verdict.inner_mime.is_some());
    // A valid trusted signature teaches the peer certificate for replies.
    assert_eq!(cert_store.list_peers().expect("list").len(), 1);
}

#[test]
fn decrypts_real_smime_enveloped_fixture() {
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    certstore::import_p12(
        &cert_store,
        &vault,
        FIXTURES.tim_rsa.as_slice(),
        "test123",
        None,
    )
    .expect("import");
    let roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &roots);
    let parsed = parse_secure_mail(FIXTURES.enc_rsa_eml.as_slice(), &context);
    let verdict = parsed.verdict.expect("encrypted verdict");
    assert!(verdict.encrypted);
    assert_eq!(verdict.decryption, DecryptionStatus::Ok);
    assert!(String::from_utf8_lossy(&parsed.source).contains("Geheimer Text fuer Tim"));
}

#[test]
fn nested_smime_auth_enveloped_roundtrip_preserves_signature() {
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    let account = AccountId::try_from(7).expect("account");
    let info = certstore::import_p12(
        &cert_store,
        &vault,
        FIXTURES.tim_rsa.as_slice(),
        "test123",
        Some(account),
    )
    .expect("import");
    let entry = cert_store
        .own_entry(&info.fingerprint)
        .expect("store read")
        .expect("entry");
    let (_, private) = certstore::unlocked_own_certs(&cert_store, &vault)
        .expect("read")
        .into_iter()
        .next()
        .expect("private key");
    let signer = sign::signer_from_parts(entry.cert_der.clone(), entry.chain_der.clone(), private)
        .expect("signer");
    let inner = b"From: tim@me.example\r\nTo: tim@me.example\r\nSubject: nested secret\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nNested S/MIME body.\r\n";
    let mail = build_smime_encrypted_mail(
        inner,
        &signer,
        std::slice::from_ref(&entry.cert_der),
        crate::smime::encrypt_decrypt::OutgoingCipher::AuthEnvelopedAes256Gcm,
        now(),
        None,
    )
    .expect("encrypted mail");
    let roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &roots);
    let parsed = parse_secure_mail(&mail, &context);
    let verdict = parsed.verdict.expect("nested verdict");
    assert_eq!(verdict.decryption, DecryptionStatus::Ok);
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert!(String::from_utf8_lossy(&parsed.source).contains("Nested S/MIME body."));
}

#[test]
fn outgoing_plan_prefers_pgp_and_enforces_policy() {
    let account = AccountId::try_from(11).expect("account");
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    keystore::generate_own_key(
        &pgp_store,
        &vault,
        Some(account),
        None,
        "tim@me.example",
        now(),
    )
    .expect("own PGP key");
    let input = PlanInput::new(
        account,
        "tim@me.example".to_owned(),
        vec!["tim@me.example".to_owned()],
    );
    let policy = OrgPolicy {
        encrypt_by_default: Some(true),
        ..OrgPolicy::default()
    };
    let plan =
        plan_for_sending(&pgp_store, &vault, &cert_store, &input, &policy).expect("PGP plan");
    assert_eq!(plan.method, Some(SecurityMethod::Pgp));
    assert!(plan.encrypt);

    let mut wrong_sender = input.clone();
    wrong_sender.from_address = "other@me.example".to_owned();
    let wrong_policy = OrgPolicy {
        require_encryption: true,
        ..OrgPolicy::default()
    };
    assert!(matches!(
        plan_for_sending(
            &pgp_store,
            &vault,
            &cert_store,
            &wrong_sender,
            &wrong_policy
        ),
        Err(AppError::PolicyDenied)
    ));

    let mime = b"From: tim@me.example\r\nTo: tim@me.example\r\nSubject: protected\r\nContent-Type: text/plain\r\n\r\nProtected body";
    let protected =
        protect(&pgp_store, &vault, &cert_store, &input, &policy, mime).expect("protect PGP mail");
    let trust_roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &trust_roots);
    let parsed = parse_secure_mail(&protected, &context);
    let verdict = parsed.verdict.expect("protected verdict");
    assert_eq!(verdict.format, SecurityFormat::PgpMime);
    assert_eq!(verdict.decryption, DecryptionStatus::Ok);
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert_eq!(verdict.protected_subject.as_deref(), Some("protected"));

    let empty_pgp = keystore::MemoryPgpKeyStore::new();
    let empty_certs = certstore::MemoryCertStore::new();
    let required = OrgPolicy {
        require_encryption: true,
        encrypt_by_default: Some(false),
        ..OrgPolicy::default()
    };
    let missing = PlanInput::new(
        account,
        "tim@me.example".to_owned(),
        vec!["nobody@example.com".to_owned()],
    );
    assert!(matches!(
        plan_for_sending(&empty_pgp, &vault, &empty_certs, &missing, &required),
        Err(AppError::PolicyDenied)
    ));
    let mut imip = missing.clone();
    imip.imip = true;
    let exempt = plan_for_sending(&empty_pgp, &vault, &empty_certs, &imip, &required)
        .expect("iMIP exemption");
    assert!(!exempt.required);
    assert!(!exempt.encrypt);
}

#[test]
fn outgoing_plan_falls_back_to_smime_and_signs_only() {
    let account = AccountId::try_from(12).expect("account");
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    let info = certstore::import_p12(
        &cert_store,
        &vault,
        FIXTURES.tim_rsa.as_slice(),
        "test123",
        Some(account),
    )
    .expect("import");
    let entry = cert_store
        .own_entry(&info.fingerprint)
        .expect("store read")
        .expect("entry");
    let (_, not_after) =
        x509::validity_window(&x509::parse_certificate(&entry.cert_der).expect("certificate"));
    cert_store
        .put_peer(certstore::PeerCertEntry {
            address: "tim@me.example".to_owned(),
            fingerprint: info.fingerprint.clone(),
            cert_der: entry.cert_der.clone(),
            not_after,
            first_seen: now(),
            last_seen: now(),
        })
        .expect("store");
    let input = PlanInput::new(
        account,
        "tim@me.example".to_owned(),
        vec!["tim@me.example".to_owned()],
    );
    let policy = OrgPolicy {
        encrypt_by_default: Some(true),
        ..OrgPolicy::default()
    };
    let plan =
        plan_for_sending(&pgp_store, &vault, &cert_store, &input, &policy).expect("S/MIME plan");
    assert_eq!(plan.method, Some(SecurityMethod::Smime));
    assert!(plan.encrypt);

    let mut sign_only_input = input.clone();
    sign_only_input.recipients.clear();
    let sign_policy = OrgPolicy {
        encrypt_by_default: Some(false),
        ..OrgPolicy::default()
    };
    let sign_plan = plan_for_sending(
        &pgp_store,
        &vault,
        &cert_store,
        &sign_only_input,
        &sign_policy,
    )
    .expect("sign-only plan");
    assert!(sign_plan.sign_only_smime);
    assert!(!sign_plan.encrypt);

    let mime = b"From: tim@me.example\r\nTo: tim@me.example\r\nSubject: signed only\r\nContent-Type: text/plain\r\n\r\nSigned body";
    let signed = protect(
        &pgp_store,
        &vault,
        &cert_store,
        &sign_only_input,
        &sign_policy,
        mime,
    )
    .expect("sign-only protect");
    let trust_roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &trust_roots);
    let parsed = parse_secure_mail(&signed, &context);
    let verdict = parsed.verdict.expect("signed verdict");
    assert_eq!(verdict.format, SecurityFormat::Smime);
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert!(!verdict.encrypted);
}

// ----- P0 #02 / P2 #2: typed outgoing envelope -----

/// Adds a peer PGP key for `address` (generated in a side store).
fn add_peer_pgp_key(store: &dyn PgpKeyStore, address: &str) {
    let side_store = keystore::MemoryPgpKeyStore::new();
    let side_vault = MemorySecretVault::new();
    let info = keystore::generate_own_key(&side_store, &side_vault, None, None, address, now())
        .expect("peer key");
    let public = keystore::parse_public_key(info.armored_public.as_bytes()).expect("public");
    keystore::upsert_peer_key(
        store,
        address,
        &public,
        keystore::PeerKeySource::Manual,
        false,
        now(),
    )
    .expect("upsert peer key")
    .expect("store");
}

fn addr(address: &str) -> EmailAddress {
    EmailAddress::parse(address).expect("valid address")
}

/// The key IDs of every PKESK packet in a PGP/MIME wire message.
fn pkesk_key_ids(wire: &[u8]) -> Vec<[u8; 8]> {
    use ::pgp::composed::{Esk, Message};
    let message = mime::parse(wire).expect("mime parse");
    let (_, _, payload_part) = mime::multipart_pair(&message).expect("two parts");
    let armored = std::str::from_utf8(mime::payload(payload_part).expect("payload")).expect("utf8");
    let (pgp_message, _) = Message::from_armor(armored.as_bytes()).expect("pgp message");
    let Message::Encrypted { esk, .. } = pgp_message else {
        panic!("encrypted message expected");
    };
    esk.iter()
        .map(|esk| match esk {
            Esk::PublicKeyEncryptedSessionKey(pkesk) => {
                let id = pkesk.id().expect("v3 pkesk key id");
                id.as_ref().try_into().expect("8-byte key id")
            }
            Esk::SymKeyEncryptedSessionKey(_) => panic!("public-key ESK expected"),
        })
        .collect()
}

#[test]
fn bcc_privacy_in_headers_and_pgp_packets() {
    let account = AccountId::try_from(21).expect("account");
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    keystore::generate_own_key(
        &pgp_store,
        &vault,
        Some(account),
        None,
        "tim@me.example",
        now(),
    )
    .expect("own key");
    add_peer_pgp_key(&pgp_store, "anna@example.com");
    add_peer_pgp_key(&pgp_store, "hidden@example.net");

    let mime_bytes = b"From: tim@me.example\r\nTo: anna@example.com\r\nBcc: hidden@example.net\r\nSubject: secret\r\nContent-Type: text/plain\r\n\r\nBody text\r\n";
    let recipients = OutgoingRecipients {
        to: vec![addr("anna@example.com")],
        cc: Vec::new(),
        bcc: vec![addr("hidden@example.net")],
    };
    let policy = OrgPolicy {
        encrypt_by_default: Some(true),
        ..OrgPolicy::default()
    };
    let message = protect_envelope_with_policy(
        &pgp_store,
        &vault,
        &cert_store,
        account,
        &recipients,
        &EnvelopeOptions::default(),
        &policy,
        now(),
        mime_bytes,
    )
    .expect("protect envelope");

    // bcc_present is derived accurately from the typed roles.
    assert!(message.plan_summary.bcc_present);
    assert_eq!(message.plan_summary.method, Some(SecurityMethod::Pgp));
    assert!(message.plan_summary.encrypt);

    // The Bcc address appears nowhere in the wire bytes; To stays visible.
    let wire = String::from_utf8_lossy(&message.raw_bytes).to_ascii_lowercase();
    assert!(
        !wire.contains("hidden@example.net"),
        "Bcc address leaked into wire bytes"
    );
    assert!(wire.contains("anna@example.com"), "To must stay visible");

    // Every PKESK packet hides its recipient behind the wildcard key ID.
    let ids = pkesk_key_ids(&message.raw_bytes);
    assert!(!ids.is_empty(), "PKESK packets expected");
    assert!(
        ids.iter().all(|id| id == &[0u8; 8]),
        "wildcard PKESK key IDs expected with Bcc: {ids:?}"
    );

    // The decrypted inner entity is exactly the Bcc-stripped input with
    // protected headers marked: signed wire bytes preserved end to end.
    let stripped = mime::strip_bcc_header(mime_bytes).expect("strip");
    let expected_inner = pgp::outgoing::add_protected_headers(&stripped).expect("protected");
    let trust_roots = roots();
    let context = incoming(&pgp_store, &vault, &cert_store, &trust_roots);
    let parsed = parse_secure_mail(&message.raw_bytes, &context);
    let verdict = parsed.verdict.expect("verdict");
    assert_eq!(verdict.decryption, DecryptionStatus::Ok);
    assert_eq!(verdict.signature, SignatureStatus::Valid);
    assert_eq!(
        verdict.inner_mime.as_deref(),
        Some(expected_inner.as_slice())
    );

    // Contrast: without Bcc recipients the real key IDs are used.
    let no_bcc = OutgoingRecipients {
        to: vec![addr("anna@example.com")],
        cc: Vec::new(),
        bcc: Vec::new(),
    };
    let plain_mime = b"From: tim@me.example\r\nTo: anna@example.com\r\nSubject: secret\r\nContent-Type: text/plain\r\n\r\nBody text\r\n";
    let message2 = protect_envelope_with_policy(
        &pgp_store,
        &vault,
        &cert_store,
        account,
        &no_bcc,
        &EnvelopeOptions::default(),
        &policy,
        now(),
        plain_mime,
    )
    .expect("protect without bcc");
    assert!(!message2.plan_summary.bcc_present);
    let ids2 = pkesk_key_ids(&message2.raw_bytes);
    assert!(!ids2.is_empty());
    assert!(
        ids2.iter().all(|id| id != &[0u8; 8]),
        "real key IDs expected without Bcc: {ids2:?}"
    );
}

/// A key list that can't be read must stop the mail. Taken for an empty list
/// it would mean "no keys", and the mail would leave without encryption.
#[test]
fn a_mail_never_loses_its_encryption_because_the_database_fails() {
    let dir = tempfile::tempdir().expect("dir");
    let key = Zeroizing::new([7u8; 32]);
    let db = Arc::new(DbHandle::open(&dir.path().join("keys.db"), key).expect("open"));
    let pgp_store = keystore::SqlitePgpKeyStore::new(Arc::clone(&db));
    let cert_store = certstore::SqliteCertStore::new(Arc::clone(&db));
    let vault = MemorySecretVault::new();
    let account = AccountId::try_from(31).expect("account");
    let me = "tim@me.example";
    keystore::generate_own_key(&pgp_store, &vault, Some(account), None, me, now()).expect("key");
    let input = PlanInput::new(account, me.to_owned(), vec![me.to_owned()]);
    let plan = || {
        plan_for_sending(
            &pgp_store,
            &vault,
            &cert_store,
            &input,
            &OrgPolicy::default(),
        )
    };
    assert!(plan().expect("plan").encrypt);

    for table in [
        "pgp_keys_store_own",
        "pgp_keys_store_peers",
        "smime_certs_store_peers",
    ] {
        let rename = |from: &str, to: &str| {
            let sql = format!("ALTER TABLE {from} RENAME TO {to}");
            db.write(|tx| Ok(tx.execute_batch(&sql)?)).expect("rename");
        };
        rename(table, "away");
        assert!(plan().is_err(), "{table} can't be read");
        rename("away", table);
    }
    assert!(plan().expect("plan again").encrypt);
}

/// A PGP store decorator counting list calls, to prove single resolution.
struct CountingPgpStore {
    inner: keystore::MemoryPgpKeyStore,
    peer_reads: AtomicUsize,
}

impl PgpKeyStore for CountingPgpStore {
    fn list_own(&self) -> Result<Vec<keystore::OwnKeyInfo>, AppError> {
        self.inner.list_own()
    }
    fn own_entry(&self, fingerprint: &str) -> Result<Option<keystore::OwnKeyEntry>, AppError> {
        self.inner.own_entry(fingerprint)
    }
    fn put_own(&self, entry: keystore::OwnKeyEntry) -> Result<(), AppError> {
        self.inner.put_own(entry)
    }
    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError> {
        self.inner.delete_own(fingerprint)
    }
    fn list_peers(&self) -> Result<Vec<keystore::PeerKeyEntry>, AppError> {
        self.peer_reads.fetch_add(1, Ordering::SeqCst);
        self.inner.list_peers()
    }
    fn put_peer(&self, entry: keystore::PeerKeyEntry) -> Result<(), AppError> {
        self.inner.put_peer(entry)
    }
}

/// A cert store decorator counting peer list calls.
struct CountingCertStore {
    inner: certstore::MemoryCertStore,
    peer_reads: AtomicUsize,
}

impl certstore::CertStore for CountingCertStore {
    fn list_own(&self) -> Result<Vec<certstore::OwnCertInfo>, AppError> {
        self.inner.list_own()
    }
    fn own_entry(&self, fingerprint: &str) -> Result<Option<certstore::OwnCertEntry>, AppError> {
        self.inner.own_entry(fingerprint)
    }
    fn put_own(&self, entry: certstore::OwnCertEntry) -> Result<(), AppError> {
        self.inner.put_own(entry)
    }
    fn delete_own(&self, fingerprint: &str) -> Result<(), AppError> {
        self.inner.delete_own(fingerprint)
    }
    fn list_peers(&self) -> Result<Vec<certstore::PeerCertEntry>, AppError> {
        self.peer_reads.fetch_add(1, Ordering::SeqCst);
        self.inner.list_peers()
    }
    fn put_peer(&self, entry: certstore::PeerCertEntry) -> Result<(), AppError> {
        self.inner.put_peer(entry)
    }
}

#[test]
fn recipients_are_resolved_exactly_once() {
    let account = AccountId::try_from(23).expect("account");
    let pgp_store = CountingPgpStore {
        inner: keystore::MemoryPgpKeyStore::new(),
        peer_reads: AtomicUsize::new(0),
    };
    let vault = MemorySecretVault::new();
    let cert_store = CountingCertStore {
        inner: certstore::MemoryCertStore::new(),
        peer_reads: AtomicUsize::new(0),
    };
    keystore::generate_own_key(
        &pgp_store,
        &vault,
        Some(account),
        None,
        "tim@me.example",
        now(),
    )
    .expect("own key");
    for address in ["anna@example.com", "bob@example.com", "hidden@example.net"] {
        add_peer_pgp_key(&pgp_store, address);
    }

    let recipients = OutgoingRecipients {
        to: vec![addr("anna@example.com")],
        cc: vec![addr("bob@example.com")],
        bcc: vec![addr("hidden@example.net")],
    };
    let policy = OrgPolicy {
        encrypt_by_default: Some(true),
        ..OrgPolicy::default()
    };
    let mime_bytes = b"From: tim@me.example\r\nTo: anna@example.com\r\nCc: bob@example.com\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nBody\r\n";
    let message = protect_envelope_with_policy(
        &pgp_store,
        &vault,
        &cert_store,
        account,
        &recipients,
        &EnvelopeOptions::default(),
        &policy,
        now(),
        mime_bytes,
    )
    .expect("protect envelope");
    assert!(message.plan_summary.encrypt);
    assert_eq!(message.plan_summary.recipients.len(), 3);

    // One snapshot read per store for the whole plan+protect flow, no matter
    // how many recipients: planning and protection share one resolution.
    assert_eq!(
        pgp_store.peer_reads.load(Ordering::SeqCst),
        1,
        "PGP peer list must be read exactly once"
    );
    assert_eq!(
        cert_store.peer_reads.load(Ordering::SeqCst),
        1,
        "cert peer list must be read exactly once"
    );
}

#[test]
fn required_encryption_refuses_unavailable_keys() {
    let account = AccountId::try_from(24).expect("account");
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    keystore::generate_own_key(
        &pgp_store,
        &vault,
        Some(account),
        None,
        "tim@me.example",
        now(),
    )
    .expect("own key");
    let recipients = OutgoingRecipients {
        to: vec![addr("nobody@example.com")],
        cc: Vec::new(),
        bcc: Vec::new(),
    };
    let mime_bytes = b"From: tim@me.example\r\nTo: nobody@example.com\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nBody\r\n";

    // Organization-required encryption with no usable recipient key.
    let required = OrgPolicy {
        require_encryption: true,
        ..OrgPolicy::default()
    };
    assert!(matches!(
        protect_envelope_with_policy(
            &pgp_store,
            &vault,
            &cert_store,
            account,
            &recipients,
            &EnvelopeOptions::default(),
            &required,
            now(),
            mime_bytes,
        ),
        Err(AppError::PolicyDenied)
    ));

    // An explicit composer encrypt request is refused the same way.
    let options = EnvelopeOptions {
        encrypt: Some(true),
        ..EnvelopeOptions::default()
    };
    assert!(matches!(
        protect_envelope_with_policy(
            &pgp_store,
            &vault,
            &cert_store,
            account,
            &recipients,
            &options,
            &OrgPolicy::default(),
            now(),
            mime_bytes,
        ),
        Err(AppError::PolicyDenied)
    ));
}

#[test]
fn signed_wire_bytes_verify_through_the_canonical_parser() {
    let account = AccountId::try_from(25).expect("account");
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    certstore::import_p12(
        &cert_store,
        &vault,
        FIXTURES.tim_rsa.as_slice(),
        "test123",
        Some(account),
    )
    .expect("import");

    // No recipients and encryption off: S/MIME sign-only.
    let recipients = OutgoingRecipients::default();
    let policy = OrgPolicy {
        encrypt_by_default: Some(false),
        ..OrgPolicy::default()
    };
    let mime_bytes = b"From: tim@me.example\r\nTo: anna@example.org\r\nSubject: signed\r\nContent-Type: text/plain\r\n\r\nSigned body\r\n";
    let message = protect_envelope_with_policy(
        &pgp_store,
        &vault,
        &cert_store,
        account,
        &recipients,
        &EnvelopeOptions::default(),
        &policy,
        now(),
        mime_bytes,
    )
    .expect("protect envelope");
    assert!(message.plan_summary.sign_only_smime);
    assert!(!message.plan_summary.encrypt);

    // The one canonical root parser recovers the exact signed span from the
    // produced wire bytes, and the detached signature verifies over it.
    let structure = mime::parse_root_mime_structure(&message.raw_bytes).expect("signed root");
    assert_eq!(structure.protocol, mime::RootSignedProtocol::Pkcs7Signature);
    let content = mime::to_crlf(structure.signed_wire);
    let trust_roots = roots();
    let verified = verify::verify_smime(
        &structure.signature_payload,
        Some(&content),
        Some("tim@me.example"),
        &trust_roots,
        now(),
    );
    assert_eq!(
        verified.result.status,
        SmimeSignatureStatus::Valid,
        "signed wire bytes must verify exactly through the canonical parser"
    );
}

#[test]
fn protected_wire_message_redacts_debug_and_canonicalizes_unsigned_bare_cr() {
    let pgp_store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let cert_store = certstore::MemoryCertStore::new();
    let account = AccountId::try_from(1).expect("id");
    let recipients = OutgoingRecipients {
        to: vec![addr("anna@example.com")],
        cc: Vec::new(),
        bcc: Vec::new(),
    };
    let options = EnvelopeOptions {
        encrypt: Some(false),
        smime_sign: false,
        autocrypt: false,
        ..EnvelopeOptions::default()
    };
    // Bare CR + bare LF on the unsigned/unencrypted path must canonicalize to strict CRLF.
    let raw =
        b"From: tim@me.example\nTo: anna@example.com\rSubject: hi\r\n\r\nSECRET-BODY-MARKER\r.\r\n";
    let msg = protect_envelope_with_policy(
        &pgp_store,
        &vault,
        &cert_store,
        account,
        &recipients,
        &options,
        &OrgPolicy::default(),
        now(),
        raw,
    )
    .expect("protect");
    assert!(
        mime::has_strict_crlf(&msg.raw_bytes),
        "unsigned wire output must have strict CRLF line endings"
    );
    let dbg = format!("{msg:?}");
    assert!(
        !dbg.contains("SECRET-BODY-MARKER"),
        "ProtectedWireMessage Debug must never contain email content: {dbg}"
    );
}
