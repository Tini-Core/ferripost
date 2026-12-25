use crate::{DbError, DbKey, Result};
use rusqlite::{Connection, OpenFlags, auto_extension::RawAutoExtension, ffi};
use std::{path::Path, sync::OnceLock};
use zeroize::Zeroizing;

pub(super) fn register_vec() -> Result<()> {
    static CODE: OnceLock<i32> = OnceLock::new();
    // SAFETY: sqlite-vec exports the SQLite extension ABI (sqlite-vec.c). Its Rust
    // declaration omits parameters. The linked function lives for this process,
    // registers functions on the supplied connection and never closes/reopens it.
    let code = *CODE.get_or_init(|| unsafe {
        let init = std::mem::transmute::<unsafe extern "C" fn(), RawAutoExtension>(
            sqlite_vec::sqlite3_vec_init,
        );
        ffi::sqlite3_auto_extension(Some(init))
    });
    check(code)
}

fn check(code: i32) -> Result<()> {
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(DbError::Initialization(code))
    }
}

/// SQLCipher takes unadorned bytes as a passphrase. This is its raw-key
/// notation, in a buffer that is scrubbed and never part of an SQL statement.
fn raw_key(key: &DbKey) -> Zeroizing<[u8; 67]> {
    let mut raw = Zeroizing::new([0u8; 67]);
    raw[..2].copy_from_slice(b"x'");
    raw[66] = b'\'';
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (byte, [high, low]) in key.iter().zip(raw[2..66].as_chunks_mut().0) {
        *high = HEX[usize::from(byte >> 4)];
        *low = HEX[usize::from(byte & 15)];
    }
    raw
}

fn apply_key(db: &Connection, key: &DbKey) -> Result<()> {
    let raw = raw_key(key);
    // SAFETY: the live, exclusively accessed connection owns the main handle.
    // SQLCipher copies the 67 bytes synchronously before raw is zeroized.
    check(unsafe { ffi::sqlite3_key_v2(db.handle(), c"main".as_ptr(), raw.as_ptr().cast(), 67) })
}

/// Attaches another database with the same key as `source`.
pub(super) fn attach(db: &Connection, path: &Path, key: &DbKey) -> Result<()> {
    let path = path.to_str().ok_or(DbError::Backup)?;
    db.execute(
        "ATTACH DATABASE ?1 AS source KEY ?2",
        rusqlite::params![path, raw_key(key).as_slice()],
    )?;
    Ok(())
}

pub(super) fn open(path: &Path, key: &DbKey, access: OpenFlags) -> Result<Connection> {
    let db = Connection::open_with_flags(path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    apply_key(&db, key)?;
    // Native SQLCipher equivalent of SQLite3MultipleCiphers' cipher='sqlcipher', legacy=4.
    db.execute_batch("PRAGMA cipher_compatibility=4; PRAGMA temp_store=MEMORY;")?;
    db.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    Ok(db)
}
