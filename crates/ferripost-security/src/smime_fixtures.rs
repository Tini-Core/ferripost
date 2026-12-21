//! OpenSSL interoperability cases, generated once per test process.
use std::{fs, process::Command, sync::LazyLock, time::SystemTime};

pub(crate) struct Fixtures {
    pub tim_rsa: Vec<u8>,
    pub tim_ec: Vec<u8>,
    pub tim_legacy: Vec<u8>,
    pub detached_eml: Vec<u8>,
    pub opaque_eml: Vec<u8>,
    pub enc_rsa_eml: Vec<u8>,
    pub enc_ec_eml: Vec<u8>,
    pub ca_pem: String,
    pub server_eku_pem: String,
    pub sign_only_pem: String,
    pub enc_only_pem: String,
    pub now: SystemTime,
}

pub(crate) static FIXTURES: LazyLock<Fixtures> = LazyLock::new(|| {
    let dir = tempfile::tempdir().expect("temporary S/MIME fixtures");
    let result = Command::new("sh")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/generate.sh"))
        .arg(dir.path())
        .output()
        .expect("run S/MIME fixture generator");
    assert!(
        result.status.success(),
        "S/MIME fixtures require OpenSSL 3 or newer with the legacy provider. See README.md."
    );
    let bytes = |name: &str| fs::read(dir.path().join(name)).expect("generated test case");
    let cert = |name: &str| String::from_utf8(bytes(name)).expect("PEM certificate");
    Fixtures {
        tim_rsa: bytes("rsa.p12"),
        tim_ec: bytes("ec.p12"),
        tim_legacy: bytes("legacy.p12"),
        detached_eml: bytes("detached.eml"),
        opaque_eml: bytes("opaque.eml"),
        enc_rsa_eml: bytes("rsa.eml"),
        enc_ec_eml: bytes("ec.eml"),
        ca_pem: cert("ca.crt"),
        server_eku_pem: cert("server.crt"),
        sign_only_pem: cert("sign.crt"),
        enc_only_pem: cert("enc.crt"),
        now: SystemTime::now(),
    }
});
