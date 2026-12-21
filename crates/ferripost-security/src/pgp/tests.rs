use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ferripost_core::{AppError, KeyLookup};
use pgp::composed::{CleartextSignedMessage, DetachedSignature, SignedPublicKey, SignedSecretKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::types::{KeyVersion, Password};
use zeroize::Zeroizing;

use super::keystore::PgpKeyStore as _;
use super::{ai_policy, keystore, lookup, outgoing, process};
use crate::mime;
use crate::security_types::SignatureStatus;
use crate::vault::MemorySecretVault;

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_000_000)
}

struct OwnFixture {
    store: keystore::MemoryPgpKeyStore,
    vault: MemorySecretVault,
    info: keystore::OwnKeyInfo,
    secret: SignedSecretKey,
    passphrase: Zeroizing<String>,
    public: SignedPublicKey,
}

fn own_fixture(address: &str) -> OwnFixture {
    own_fixture_with_version(address, KeyVersion::V4)
}

#[test]
fn hybrid_recipient_gets_one_hybrid_packet_and_classical_peer_gets_one_classical_packet() {
    use pgp::composed::{Esk, Message};
    use pgp::crypto::public_key::PublicKeyAlgorithm;
    use pgp::types::KeyDetails as _;

    let hybrid = own_fixture("hybrid@example.test");
    let classical = own_fixture("classical@example.test");
    let mut classical_public = classical.public.clone();
    classical_public
        .public_subkeys
        .retain(|key| key.algorithm() != PublicKeyAlgorithm::MlKem768X25519);
    let armored = outgoing::encrypt_armored(
        b"Test message",
        &[hybrid.public.clone(), classical_public],
        &hybrid.secret,
        &hybrid.passphrase,
        false,
    )
    .expect("encrypted message");
    let (Message::Encrypted { esk, .. }, _) =
        Message::from_armor(armored.as_bytes()).expect("OpenPGP message")
    else {
        panic!("expected encrypted message");
    };
    let [
        Esk::PublicKeyEncryptedSessionKey(first),
        Esk::PublicKeyEncryptedSessionKey(second),
    ] = esk.as_slice()
    else {
        panic!("expected one encrypted session key per recipient");
    };
    assert_eq!(
        first.algorithm().expect("hybrid packet"),
        PublicKeyAlgorithm::MlKem768X25519
    );
    assert_eq!(
        second.algorithm().expect("classical packet"),
        PublicKeyAlgorithm::ECDH
    );
    for recipient in [hybrid, classical] {
        let incoming = process::PgpIncoming {
            store: &recipient.store,
            vault: &recipient.vault,
            sender_domain_verified: false,
            now: now(),
        };
        let decrypted = incoming
            .decrypt_armored(&armored, None, &[])
            .expect("recipient decrypts");
        assert_eq!(decrypted.data, b"Test message");
    }
}

fn own_fixture_with_version(address: &str, version: KeyVersion) -> OwnFixture {
    let store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info = keystore::generate_own_key_with_version(
        &store,
        &vault,
        None,
        None,
        address,
        now(),
        version,
    )
    .expect("generate key");
    let (secret, passphrase) =
        keystore::unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock key");
    let public = keystore::parse_public_key(info.armored_public.as_bytes()).expect("public key");
    OwnFixture {
        store,
        vault,
        info,
        secret,
        passphrase,
        public,
    }
}

#[test]
fn pgp_mime_roundtrip_signs_and_protects_subject() {
    let fixture = own_fixture("tim@me.example");
    let inner = b"From: tim@me.example\r\nTo: tim@me.example\r\nSubject: Secret subject\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello encrypted world.\r\n";
    let mail = outgoing::build_encrypted_mail(
        inner,
        std::slice::from_ref(&fixture.public),
        &fixture.secret,
        &fixture.passphrase,
        false,
        None,
    )
    .expect("build encrypted mail");
    let outer = String::from_utf8_lossy(&mail);
    assert!(outer.contains("Subject: ..."));
    assert!(!outer.contains("Subject: Secret subject"));
    assert!(outer.contains("multipart/encrypted"));

    let incoming = process::PgpIncoming {
        store: &fixture.store,
        vault: &fixture.vault,
        sender_domain_verified: false,
        now: now(),
    };
    let result = process::decrypt_pgp_mime(&mail, &incoming, Some("tim@me.example"))
        .expect("decrypt PGP/MIME");
    assert_eq!(result.signature.status, SignatureStatus::Valid);
    assert_eq!(result.protected_subject.as_deref(), Some("Secret subject"));
    assert!(String::from_utf8_lossy(&result.inner_mime).contains("protected-headers=\"v1\""));
    assert!(String::from_utf8_lossy(&result.source).contains("Subject: Secret subject"));
}

#[test]
fn v6_message_roundtrip() {
    let fixture = own_fixture_with_version("v6@me.example", KeyVersion::V6);
    let inner = b"Content-Type: text/plain\r\n\r\nV6 secret";
    let armored = outgoing::encrypt_armored(
        inner,
        std::slice::from_ref(&fixture.public),
        &fixture.secret,
        &fixture.passphrase,
        false,
    )
    .expect("encrypt v6");
    let incoming = process::PgpIncoming {
        store: &fixture.store,
        vault: &fixture.vault,
        sender_domain_verified: false,
        now: now(),
    };
    let result = incoming
        .decrypt_armored(&armored, Some("v6@me.example"), &[])
        .expect("decrypt v6");
    assert_eq!(result.data, inner);
    assert_eq!(result.signature.status, SignatureStatus::Valid);
}

#[test]
fn pgp_mime_wildcard_recipients_still_roundtrip() {
    let fixture = own_fixture("tim@me.example");
    let inner =
        b"From: tim@me.example\r\nSubject: hidden\r\nContent-Type: text/plain\r\n\r\nBcc body";
    let mail = outgoing::build_encrypted_mail(
        inner,
        std::slice::from_ref(&fixture.public),
        &fixture.secret,
        &fixture.passphrase,
        true,
        None,
    )
    .expect("build wildcard mail");
    let incoming = process::PgpIncoming {
        store: &fixture.store,
        vault: &fixture.vault,
        sender_domain_verified: false,
        now: now(),
    };
    let result = process::decrypt_pgp_mime(&mail, &incoming, Some("tim@me.example"))
        .expect("decrypt wildcard mail");
    assert_eq!(result.signature.status, SignatureStatus::Valid);
    assert!(String::from_utf8_lossy(&result.inner_mime).contains("Bcc body"));
}

#[test]
fn autocrypt_import_requires_verified_sender_domain() {
    let fixture = own_fixture("tim@me.example");
    let header = outgoing::autocrypt_header("tim@me.example", &fixture.public, true)
        .expect("autocrypt header");
    let header = format!("Autocrypt: {header}\r\n\r\n");
    let (fields, _) = mime::headers_and_body(header.as_bytes());
    let store = keystore::MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let unverified = process::PgpIncoming {
        store: &store,
        vault: &vault,
        sender_domain_verified: false,
        now: now(),
    };
    assert!(
        unverified
            .verification_keys(Some("tim@me.example"), &fields)
            .is_empty()
    );
    assert!(store.list_peers().is_empty());

    let verified = process::PgpIncoming {
        store: &store,
        vault: &vault,
        sender_domain_verified: true,
        now: now(),
    };
    assert_eq!(
        verified
            .verification_keys(Some("tim@me.example"), &fields)
            .len(),
        1
    );
    assert_eq!(store.list_peers().len(), 1);
    assert!(store.list_peers()[0].prefer_encrypt_mutual);
}

#[test]
fn detached_and_inline_signatures_verify() {
    let fixture = own_fixture("tim@me.example");
    let content = b"Content-Type: text/plain\r\n\r\nHello detached.\r\n";
    let signature = DetachedSignature::sign_binary_data(
        rand08::thread_rng(),
        &fixture.secret.primary_key,
        &Password::from(fixture.passphrase.as_str()),
        HashAlgorithm::Sha256,
        content.as_slice(),
    )
    .expect("detached signature");
    let armored = signature
        .to_armored_string(Default::default())
        .expect("armor signature");
    let body = format!(
        "Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; boundary=b\r\n\r\n--b\r\n{}\r\n--b\r\nContent-Type: application/pgp-signature\r\n\r\n{}\r\n--b--\r\n",
        String::from_utf8_lossy(content),
        armored
    );
    let verdict = process::verify_pgp_multipart_signed(
        &mime::parse(body.as_bytes()).expect("parse"),
        std::slice::from_ref(&fixture.public),
        Some("tim@me.example"),
    );
    assert_eq!(verdict.status, SignatureStatus::Valid);
    let tampered = body.replace("Hello detached", "Forged detached");
    assert_eq!(
        process::verify_pgp_multipart_signed(
            &mime::parse(tampered.as_bytes()).expect("parse"),
            std::slice::from_ref(&fixture.public),
            Some("tim@me.example"),
        )
        .status,
        SignatureStatus::Invalid
    );
    let other = own_fixture("other@example.com");
    assert_eq!(
        process::verify_pgp_multipart_signed(
            &mime::parse(body.as_bytes()).expect("parse"),
            std::slice::from_ref(&other.public),
            Some("tim@me.example"),
        )
        .status,
        SignatureStatus::UnknownKey
    );

    let cleartext = CleartextSignedMessage::sign(
        rand08::thread_rng(),
        "Hello inline.",
        &fixture.secret.primary_key,
        &Password::from(fixture.passphrase.as_str()),
    )
    .expect("cleartext signature");
    let cleartext = cleartext
        .to_armored_string(Default::default())
        .expect("armor cleartext");
    let source = format!("Content-Type: text/plain\r\n\r\n{cleartext}");
    let incoming = process::PgpIncoming {
        store: &fixture.store,
        vault: &fixture.vault,
        sender_domain_verified: false,
        now: now(),
    };
    let result = process::handle_inline_pgp(source.as_bytes(), &incoming, Some("tim@me.example"))
        .expect("inline result");
    assert_eq!(result.signature.status, SignatureStatus::Valid);
    assert!(String::from_utf8_lossy(&result.inner_mime).contains("Hello inline."));
}

struct FakeFetch {
    calls: Mutex<Vec<String>>,
    response: Mutex<Option<lookup::LookupResponse>>,
}

impl FakeFetch {
    fn new(response: Option<lookup::LookupResponse>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: Mutex::new(response),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().map(|calls| calls.len()).unwrap_or(0)
    }
}

impl lookup::KeyLookupFetch for FakeFetch {
    fn fetch(&self, url: &str) -> Result<lookup::LookupResponse, AppError> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(url.to_owned());
        }
        self.response
            .lock()
            .ok()
            .and_then(|response| response.clone())
            .ok_or(AppError::Unavailable)
    }
}

#[test]
fn wkd_urls_and_local_only_kill_switch() {
    assert_eq!(lookup::zbase32(&[0]), "yy");
    let urls = lookup::wkd_urls("Tim@Example.COM").expect("WKD URLs");
    assert!(urls.advanced.starts_with("https://openpgpkey.example.com/"));
    assert!(urls.direct.starts_with("https://example.com/"));
    assert!(urls.advanced.contains("?l=tim"));
    assert!(lookup::wkd_urls("not-an-address").is_none());

    let store = keystore::MemoryPgpKeyStore::new();
    let fetch = FakeFetch::new(None);
    let client = lookup::KeyLookupClient::new(
        &store,
        &fetch,
        KeyLookup::WkdAndKeyserver,
        true,
        "keys.openpgp.org",
    );
    assert!(
        client
            .find_recipient_key("tim@example.com", now())
            .is_none()
    );
    assert_eq!(fetch.call_count(), 0);
}

#[test]
fn lookup_stores_wkd_key_and_caches_misses() {
    let fixture = own_fixture("tim@example.com");
    let response = lookup::LookupResponse {
        final_url: lookup::wkd_urls("tim@example.com").expect("WKD").advanced,
        body: fixture.info.armored_public.as_bytes().to_vec(),
    };
    let store = keystore::MemoryPgpKeyStore::new();
    let fetch = FakeFetch::new(Some(response));
    let client =
        lookup::KeyLookupClient::new(&store, &fetch, KeyLookup::Wkd, false, "keys.openpgp.org");
    assert!(
        client
            .find_recipient_key("tim@example.com", now())
            .is_some()
    );
    assert_eq!(fetch.call_count(), 1);
    assert_eq!(store.list_peers().len(), 1);

    let missing_store = keystore::MemoryPgpKeyStore::new();
    let missing_fetch = FakeFetch::new(None);
    let missing = lookup::KeyLookupClient::new(
        &missing_store,
        &missing_fetch,
        KeyLookup::WkdAndKeyserver,
        false,
        "keys.openpgp.org",
    );
    assert!(
        missing
            .find_recipient_key("nobody@example.com", now())
            .is_none()
    );
    let after_first = missing_fetch.call_count();
    assert!(after_first > 0);
    assert!(
        missing
            .find_recipient_key("nobody@example.com", now())
            .is_none()
    );
    assert_eq!(missing_fetch.call_count(), after_first);
}

#[test]
fn lookup_rejects_insecure_final_url_and_oversize_response() {
    let fixture = own_fixture("tim@example.com");
    for response in [
        lookup::LookupResponse {
            final_url: "http://example.com/key".to_owned(),
            body: fixture.info.armored_public.as_bytes().to_vec(),
        },
        lookup::LookupResponse {
            final_url: "https://example.com/key".to_owned(),
            body: fixture.info.armored_public.as_bytes().to_vec(),
        },
        lookup::LookupResponse {
            final_url: lookup::wkd_urls("tim@example.com").expect("WKD").advanced,
            body: vec![0; lookup::MAX_RESPONSE_BYTES + 1],
        },
    ] {
        let store = keystore::MemoryPgpKeyStore::new();
        let fetch = FakeFetch::new(Some(response));
        let client =
            lookup::KeyLookupClient::new(&store, &fetch, KeyLookup::Wkd, false, "keys.openpgp.org");
        assert!(
            client
                .find_recipient_key("tim@example.com", now())
                .is_none()
        );
        assert!(store.list_peers().is_empty());
    }
}

#[test]
fn ai_policy_defaults_to_local_and_fails_closed() {
    assert_eq!(ai_policy::parse_ai_policy(None), ai_policy::AiPolicy::Local);
    assert_eq!(
        ai_policy::parse_ai_policy(Some("all")),
        ai_policy::AiPolicy::All
    );
    assert!(!ai_policy::profile_allowed(
        ai_policy::AiPolicy::Local,
        false
    ));
    assert!(ai_policy::profile_allowed(ai_policy::AiPolicy::Local, true));
    assert!(!ai_policy::profile_allowed(ai_policy::AiPolicy::Off, true));
    assert!(ai_policy::profile_allowed(ai_policy::AiPolicy::All, false));
}
