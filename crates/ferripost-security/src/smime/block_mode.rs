use cbc::cipher::{
    BlockCipherDecrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit,
    block_padding::Pkcs7,
};
use const_oid::ObjectIdentifier;
use ferripost_core::AppError;
use zeroize::Zeroizing;

use super::oids;

// Legacy CBC is unauthenticated by itself and RustCrypto's PKCS#7 padding
// checks run in variable time. PKCS#12 verifies its MAC before decryption
// when present. CMS CBC is only offered for legacy interoperability.

pub(super) fn encrypt_aes256(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, AppError> {
    let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv)
        .map_err(|_| AppError::InvalidInput)?;
    Ok(cipher.encrypt_padded_vec::<Pkcs7>(data))
}

pub(super) fn decrypt_aes(
    algorithm: ObjectIdentifier,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    match algorithm {
        oids::AES128_CBC => decrypt::<aes::Aes128>(key, iv, data),
        oids::AES192_CBC => decrypt::<aes::Aes192>(key, iv, data),
        oids::AES256_CBC => decrypt::<aes::Aes256>(key, iv, data),
        _ => Err(AppError::InvalidInput),
    }
}

pub(super) fn decrypt<C: BlockCipherDecrypt + KeyInit>(
    key: &[u8],
    iv: &[u8],
    data: &[u8],
) -> Result<Zeroizing<Vec<u8>>, AppError> {
    let cipher =
        cbc::Decryptor::<C>::new_from_slices(key, iv).map_err(|_| AppError::InvalidInput)?;
    let mut buffer = Zeroizing::new(data.to_vec());
    let length = cipher
        .decrypt_padded::<Pkcs7>(&mut buffer)
        .map_err(|_| AppError::InvalidInput)?
        .len();
    buffer.truncate(length);
    Ok(buffer)
}
