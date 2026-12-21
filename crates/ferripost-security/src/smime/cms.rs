//! CMS content framing around RustCrypto CMS types.

use const_oid::ObjectIdentifier;
use der::{Any, Encode, EncodeValue, Sequence, Tagged, asn1::OctetString};
use ferripost_core::AppError;

pub use ::cms::{
    authenveloped_data::AuthEnvelopedData,
    cert::{CertificateChoices, IssuerAndSerialNumber},
    content_info::{CmsVersion, ContentInfo},
    enveloped_data::{
        EncryptedContentInfo, EnvelopedData, KeyAgreeRecipientIdentifier, KeyAgreeRecipientInfo,
        KeyTransRecipientInfo, OriginatorIdentifierOrKey, OriginatorPublicKey,
        RecipientEncryptedKey, RecipientIdentifier, RecipientInfo, RecipientInfos,
    },
    signed_data::{
        CertificateSet, EncapsulatedContentInfo, SignedData, SignerIdentifier, SignerInfo,
        SignerInfos,
    },
};

pub(super) fn wrap(
    oid: ObjectIdentifier,
    content: &(impl EncodeValue + Tagged),
) -> Result<Vec<u8>, AppError> {
    let content = Any::encode_from(content).map_err(|_| AppError::InvalidInput)?;
    ContentInfo {
        content_type: oid,
        content,
    }
    .to_der()
    .map_err(|_| AppError::InvalidInput)
}

/// AES-GCM parameters (RFC 5084, 3.1): nonce plus ICV length.
#[derive(Clone, Debug, Sequence)]
pub struct GcmParameters {
    pub aes_nonce: OctetString,
    #[asn1(default = "default_icv_len")]
    pub aes_icv_len: u64,
}

fn default_icv_len() -> u64 {
    12
}
