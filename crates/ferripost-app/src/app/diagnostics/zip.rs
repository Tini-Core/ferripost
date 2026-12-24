//! Writes a ZIP archive of a few small files.

use std::io::Write as _;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

/// The version of the format that knows Deflate.
const VERSION: u16 = 20;
const DEFLATE: u16 = 8;
/// The names are UTF-8.
const FLAGS: u16 = 1 << 11;
/// 1 January 1980, the first day that the format knows.
const DATE: u16 = (1 << 5) | 1;
/// A plain file that only its owner can read, as Unix systems store it.
const MODE: u32 = 0o100_600 << 16;

fn too_large() -> std::io::Error {
    std::io::Error::other("too large for a ZIP archive")
}

/// The files with their names, in this order.
pub fn write(files: &[(String, Vec<u8>)]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let offset = u32::try_from(out.len()).map_err(|_| too_large())?;
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;
        let mut crc = Crc::new();
        crc.update(data);

        // The same in front of the file and in the directory at the end.
        let mut about = Vec::new();
        for value in [VERSION, FLAGS, DEFLATE, 0, DATE] {
            about.extend(value.to_le_bytes());
        }
        about.extend(crc.sum().to_le_bytes());
        for size in [packed.len(), data.len()] {
            about.extend(u32::try_from(size).map_err(|_| too_large())?.to_le_bytes());
        }
        about.extend(
            u16::try_from(name.len())
                .map_err(|_| too_large())?
                .to_le_bytes(),
        );
        about.extend(0_u16.to_le_bytes());

        out.extend(b"PK\x03\x04");
        out.extend(&about);
        out.extend(name.as_bytes());
        out.extend(packed);

        directory.extend(b"PK\x01\x02");
        // Made on Unix, so that the mode counts.
        directory.extend((3 << 8 | VERSION).to_le_bytes());
        directory.extend(&about);
        directory.extend([0; 6]);
        directory.extend(MODE.to_le_bytes());
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let start = u32::try_from(out.len()).map_err(|_| too_large())?;
    let size = u32::try_from(directory.len()).map_err(|_| too_large())?;
    let count = u16::try_from(files.len()).map_err(|_| too_large())?;
    out.extend(directory);
    out.extend(b"PK\x05\x06");
    out.extend([0; 4]);
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use std::io::Read as _;

    use super::*;

    /// Reads the files back out of an archive.
    pub fn read(archive: &[u8]) -> Vec<(String, Vec<u8>)> {
        let number = |at: usize, len: usize| {
            archive[at..at + len]
                .iter()
                .rev()
                .fold(0, |sum, byte| sum << 8 | usize::from(*byte))
        };
        let mut files = Vec::new();
        let mut at = 0;
        while archive[at..].starts_with(b"PK\x03\x04") {
            let (packed, size) = (number(at + 18, 4), number(at + 22, 4));
            let name = at + 30..at + 30 + number(at + 26, 2);
            let data = &archive[name.end..name.end + packed];
            at = name.end + packed;
            let mut plain = Vec::new();
            flate2::read::DeflateDecoder::new(data)
                .read_to_end(&mut plain)
                .expect("deflate");
            assert_eq!(plain.len(), size);
            let name = String::from_utf8(archive[name].to_vec()).expect("name");
            files.push((name, plain));
        }
        files
    }

    #[test]
    fn the_files_come_out_as_they_went_in() {
        let files = [
            ("README.txt".to_owned(), b"Hello".to_vec()),
            ("sessions/größe.json".to_owned(), vec![b'a'; 10_000]),
            ("empty".to_owned(), Vec::new()),
        ];
        let archive = write(&files).expect("write");
        assert!(archive.len() < 1_000);
        assert_eq!(read(&archive), files);
        if let Ok(file) = std::env::var("FERRIPOST_TEST_ZIP") {
            std::fs::write(file, archive).expect("write");
        }
    }
}
