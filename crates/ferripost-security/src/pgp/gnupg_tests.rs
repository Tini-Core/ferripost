//! Mail in the format GnuPG 2.4 uses for its own keys: an "OCB Encrypted Data
//! Packet" (type 20), which is in LibrePGP but not in RFC 9580.
//!
//! The packets are built here, so that no private key is in the repository. The
//! last tests compare with a real GnuPG and only run on request.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::SystemTime;

use pgp::bytes::BytesMut;
use pgp::composed::{MessageBuilder, RawSessionKey, SignedPublicKey};
use pgp::crypto::{aead::AeadAlgorithm, hash::HashAlgorithm, sym::SymmetricKeyAlgorithm};
use pgp::packet::{PacketTrait as _, PublicKeyEncryptedSessionKey};
use pgp::types::Password;

use super::encryption_key;
use super::keystore::{self, MemoryPgpKeyStore};
use super::process::{PgpDecrypted, PgpIncoming, decrypt_parsed_mime};
use crate::mime;
use crate::security_types::SignatureStatus;
use crate::vault::MemorySecretVault;

const ME: &str = "me@example.invalid";
const TAG_BYTES: usize = 16;

struct Reader {
    store: MemoryPgpKeyStore,
    vault: MemorySecretVault,
}

impl Reader {
    fn new() -> Self {
        Self {
            store: MemoryPgpKeyStore::new(),
            vault: MemorySecretVault::new(),
        }
    }

    fn with_own_key() -> (Self, SignedPublicKey) {
        let reader = Self::new();
        let info = keystore::generate_own_key(
            &reader.store,
            &reader.vault,
            None,
            None,
            ME,
            SystemTime::now(),
        )
        .expect("key");
        let public = keystore::parse_public_key(info.armored_public.as_bytes()).expect("public");
        (reader, public)
    }

    fn incoming(&self) -> PgpIncoming<'_> {
        PgpIncoming {
            store: &self.store,
            vault: &self.vault,
            sender_domain_verified: false,
            now: SystemTime::now(),
        }
    }

    fn open(&self, armored: &str) -> Option<PgpDecrypted> {
        self.incoming().decrypt_armored(armored, Some(ME), &[])
    }

    /// `text`, signed by the own key, as packets that are not encrypted yet.
    fn signed(&self, text: &[u8]) -> Vec<u8> {
        let (secret, passphrase) = keystore::unlocked_own_keys(&self.store, &self.vault)
            .expect("keys")
            .remove(0);
        let mut builder = MessageBuilder::from_bytes("", text.to_vec());
        builder.sign(
            &secret.primary_key,
            Password::from(passphrase.as_str()),
            HashAlgorithm::Sha256,
        );
        builder.to_vec(&mut rand::rng()).expect("signed message")
    }
}

/// The parts of an encrypted message, so that a test can damage one of them.
struct OcbMessage {
    session_key_packet: Vec<u8>,
    /// Version, cipher, mode, chunk size and initialization vector.
    header: Vec<u8>,
    /// Every chunk with its tag, then the tag over the total length.
    chunks: Vec<Vec<u8>>,
}

impl OcbMessage {
    /// Encrypts `packets` in chunks of 64 bytes, as LibrePGP describes it.
    fn new(packets: &[u8], recipient: &SignedPublicKey) -> Self {
        let cipher = SymmetricKeyAlgorithm::AES256;
        let mode = AeadAlgorithm::Ocb;
        let key = [7u8; 32];
        let iv = [9u8; 15];
        let seal = |index: u64, total: Option<u64>, data: &[u8]| {
            let mut nonce = iv;
            for (byte, value) in nonce[7..].iter_mut().zip(index.to_be_bytes()) {
                *byte ^= value;
            }
            let mut associated = vec![0xd4, 1, cipher.into(), mode.into(), 0];
            associated.extend(index.to_be_bytes());
            associated.extend(total.into_iter().flat_map(u64::to_be_bytes));
            let mut buffer = BytesMut::from(data);
            mode.encrypt_in_place(&cipher, &key, &nonce, &associated, &mut buffer)
                .expect("encrypt chunk");
            buffer.to_vec()
        };
        let mut chunks: Vec<Vec<u8>> = (0u64..)
            .zip(packets.chunks(64))
            .map(|(index, chunk)| seal(index, None, chunk))
            .collect();
        let count = u64::try_from(chunks.len()).expect("count");
        let total = u64::try_from(packets.len()).expect("length");
        chunks.push(seal(count, Some(total), &[]));

        let mut header = vec![1, cipher.into(), mode.into(), 0];
        header.extend(iv);
        let subkey = encryption_key::select(recipient, SystemTime::now()).expect("subkey");
        let session_key = PublicKeyEncryptedSessionKey::from_session_key_v3(
            &mut rand::rng(),
            &RawSessionKey::from(key.as_slice()),
            cipher,
            subkey,
            false,
        )
        .expect("session key packet");
        let mut session_key_packet = Vec::new();
        session_key
            .to_writer_with_header(&mut session_key_packet)
            .expect("write session key");
        Self {
            session_key_packet,
            header,
            chunks,
        }
    }

    fn armored(&self) -> String {
        let body = [self.header.clone(), self.chunks.concat()].concat();
        let mut packets = self.session_key_packet.clone();
        packets.extend([0xd4, 0xff]);
        packets.extend(u32::try_from(body.len()).expect("length").to_be_bytes());
        packets.extend(body);
        armor(&packets)
    }
}

fn armor(packets: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let lines: Vec<String> = STANDARD
        .encode(packets)
        .as_bytes()
        .chunks(64)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect();
    format!(
        "-----BEGIN PGP MESSAGE-----\n\n{}\n-----END PGP MESSAGE-----\n",
        lines.join("\n")
    )
}

#[test]
fn a_mail_in_the_format_of_gnupg_is_opened_and_its_signature_checked() {
    let (reader, public) = Reader::with_own_key();
    let inner = "Content-Type: text/plain; charset=utf-8\r\nSubject: Offer\r\n\r\nGrüße\r\n";
    let armored = OcbMessage::new(&reader.signed(inner.as_bytes()), &public).armored();
    let mail = format!(
        "From: {ME}\r\nSubject: ...\r\nContent-Type: multipart/encrypted; \
         protocol=\"application/pgp-encrypted\"; boundary=b\r\n\r\n\
         --b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
         --b\r\nContent-Type: application/octet-stream\r\n\r\n{armored}\r\n--b--\r\n"
    );
    let outer = mime::parse(mail.as_bytes()).expect("mail");
    let opened = decrypt_parsed_mime(&outer, &reader.incoming(), Some(ME)).expect("opened");
    assert_eq!(opened.inner_mime, inner.as_bytes());
    assert_eq!(opened.signature.status, SignatureStatus::Valid);
}

#[test]
fn every_length_around_the_end_of_a_chunk_is_read_completely() {
    let (reader, public) = Reader::with_own_key();
    // Lengths of the packets. The text is shorter by its header of 8 bytes.
    for length in [8usize, 63, 64, 65, 127, 128, 129] {
        let text = vec![b'x'; length - 8];
        let packets = MessageBuilder::from_bytes("", text.clone())
            .to_vec(&mut rand::rng())
            .expect("message");
        assert_eq!(packets.len(), length);
        let opened = reader.open(&OcbMessage::new(&packets, &public).armored());
        assert_eq!(opened.expect("opened").data, text, "{length} bytes");
    }
}

#[test]
fn a_changed_or_shortened_mail_shows_nothing() {
    let (reader, public) = Reader::with_own_key();
    let packets = reader.signed(&[b'x'; 300]);
    let message = || OcbMessage::new(&packets, &public);
    assert!(reader.open(&message().armored()).is_some());
    let last = message().chunks.len() - 1;
    assert!(last > 3);

    for chunk in [0, last / 2, last - 1, last] {
        let mut changed = message();
        changed.chunks[chunk][0] ^= 1;
        assert!(reader.open(&changed.armored()).is_none(), "chunk {chunk}");
    }
    // Version, cipher, mode, chunk size, both ends of the vector.
    for byte in [0, 1, 2, 3, 4, 18] {
        let mut changed = message();
        changed.header[byte] ^= 1;
        assert!(reader.open(&changed.armored()).is_none(), "header {byte}");
    }
    // Whole chunks missing at the end, with and without the closing tag.
    for keep in [0, 1, last - 1] {
        let mut cut = message();
        let end = cut.chunks.pop().expect("closing tag");
        cut.chunks.truncate(keep);
        assert!(reader.open(&cut.armored()).is_none(), "{keep} chunks");
        cut.chunks.push(end);
        assert!(reader.open(&cut.armored()).is_none(), "{keep} and the tag");
    }
    let mut swapped = message();
    swapped.chunks.swap(1, 2);
    assert!(reader.open(&swapped.armored()).is_none());
    let mut no_tag = message();
    let short = no_tag.chunks[last].len() - TAG_BYTES;
    no_tag.chunks[last].truncate(short);
    assert!(reader.open(&no_tag.armored()).is_none());
}

#[test]
fn a_mail_for_someone_else_stays_closed() {
    let (sender, _) = Reader::with_own_key();
    let (_, other) = Reader::with_own_key();
    let armored = OcbMessage::new(&sender.signed(b"text"), &other).armored();
    assert!(sender.open(&armored).is_none());
}

/// Runs GnuPG with its own, temporary key folder.
struct Gnupg(tempfile::TempDir);

impl Gnupg {
    fn run(&self, args: &[&str]) -> Vec<u8> {
        let output = Command::new("gpg")
            .arg("--homedir")
            .arg(self.0.path())
            .args(["--batch", "--yes", "--quiet", "--trust-model", "always"])
            .args(["--pinentry-mode", "loopback", "--passphrase", ""])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run gpg");
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    /// Makes a key for [`ME`] and imports it into Ferripost.
    fn reader(&self, algorithm: &str) -> Reader {
        self.run(&["--quick-gen-key", ME, algorithm, "default", "never"]);
        if algorithm != "default" {
            // GnuPG only adds the part for encryption to its default key.
            let list = self.run(&["--with-colons", "--list-keys", ME]);
            let list = String::from_utf8(list).expect("list");
            let fingerprint = list
                .lines()
                .find_map(|line| line.strip_prefix("fpr:::::::::")?.strip_suffix(':'))
                .expect("fingerprint");
            self.run(&["--quick-add-key", fingerprint, algorithm, "encr", "never"]);
        }
        let secret = self.run(&["--armor", "--export-secret-keys", ME]);
        let secret = String::from_utf8(secret).expect("secret key");
        let reader = Reader::new();
        let now = SystemTime::now();
        keystore::import_own_key(&reader.store, &reader.vault, None, &secret, None, now)
            .expect("import own key");
        reader
    }

    fn encrypt(&self, file: &Path, args: &[&str]) -> String {
        let file = file.to_str().expect("path");
        let out = self.run(&[args, &["--armor", "--output", "-", "--encrypt", file]].concat());
        String::from_utf8(out).expect("armor")
    }
}

impl Drop for Gnupg {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(self.0.path())
            .args(["--kill", "all"])
            .status();
    }
}

/// What GnuPG writes for a new key, in every way it may be asked to.
fn opens_mail_to(algorithm: &str) {
    let gnupg = Gnupg(tempfile::tempdir().expect("dir"));
    let sender = "sender@example.invalid";
    gnupg.run(&["--quick-gen-key", sender, "default", "default", "never"]);
    let sender_key = String::from_utf8(gnupg.run(&["--armor", "--export", sender])).expect("key");
    let reader = gnupg.reader(algorithm);
    keystore::import_peer_key(&reader.store, &sender_key, SystemTime::now())
        .expect("import sender");
    let file = gnupg.0.path().join("text");

    // An odd length well above the largest chunk of 4 MiB.
    let long: Vec<u8> = (0..9_437_187u32).map(|n| n.to_be_bytes()[3]).collect();
    for (text, options) in [
        (&b"short"[..], &["-r", ME][..]),
        (b"hidden", &["-R", ME]),
        (b"two", &["-r", sender, "-r", ME]),
        (b"", &["-r", ME]),
        (&long, &["-r", ME]),
        (&long, &["-r", ME, "--compress-algo", "none"]),
    ] {
        std::fs::write(&file, text).expect("text");
        let label = format!("{options:?} {}", text.len());
        let armored = gnupg.encrypt(&file, options);
        assert!(uses_ocb(&armored), "{label}: GnuPG chose another format");
        let opened = reader.open(&armored).expect(&label);
        assert!(opened.data == text, "{label}");
        assert_eq!(opened.signature.status, SignatureStatus::None, "{label}");

        let signed = ["--local-user", sender, "--sign"];
        let armored = gnupg.encrypt(&file, &[options, &signed].concat());
        let opened = reader
            .incoming()
            .decrypt_armored(&armored, Some(sender), &[])
            .expect(&label);
        assert!(opened.data == text, "{label} signed");
        assert_eq!(opened.signature.status, SignatureStatus::Valid, "{label}");
    }
}

#[test]
#[ignore = "needs GnuPG 2.4: cargo test -p ferripost-security real_gnupg -- --ignored"]
fn mail_from_a_real_gnupg_to_its_default_key_is_opened() {
    opens_mail_to("default");
}

#[test]
#[ignore = "needs GnuPG 2.4: cargo test -p ferripost-security real_gnupg -- --ignored"]
fn mail_from_a_real_gnupg_to_an_rsa_key_is_opened() {
    opens_mail_to("rsa3072");
}

/// 64 lengths in a row meet every position of the end in a chunk of 64 bytes.
#[test]
#[ignore = "needs GnuPG 2.4: cargo test -p ferripost-security real_gnupg -- --ignored"]
fn mail_of_any_length_from_a_real_gnupg_is_opened() {
    let gnupg = Gnupg(tempfile::tempdir().expect("dir"));
    let reader = gnupg.reader("default");
    let small = ["-r", ME, "--compress-algo", "none", "--chunk-size", "6"];
    std::thread::scope(|scope| {
        for start in [100, 116, 132, 148] {
            let (gnupg, reader) = (&gnupg, &reader);
            scope.spawn(move || {
                let file = gnupg.0.path().join(format!("text-{start}"));
                for length in start..start + 16 {
                    let text = vec![b'x'; length];
                    std::fs::write(&file, &text).expect("text");
                    let armored = gnupg.encrypt(&file, &small);
                    assert!(uses_ocb(&armored));
                    let opened = reader.open(&armored);
                    assert_eq!(opened.expect("opened").data, text, "{length} bytes");
                }
            });
        }
    });
}

fn uses_ocb(armored: &str) -> bool {
    use pgp::composed::{Edata, Message};
    let (message, _) = Message::from_armor(armored.as_bytes()).expect("message");
    matches!(
        message,
        Message::Encrypted {
            edata: Edata::GnupgAeadData { .. },
            ..
        }
    )
}
