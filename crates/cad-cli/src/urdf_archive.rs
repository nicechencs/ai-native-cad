//! Stored ZIP encoding for URDF packages shared by the CLI and desktop.
//! Both binaries have `zip` as a dev-dependency only. That reader independently
//! checks the archive in tests. This writer uses ZIP32 and rejects larger inputs.

use std::fs;
use std::io;
use std::path::Path;

const VERSION: u16 = 20;
const UTF8_NAME: u16 = 1 << 11;
const DOS_DATE_1980_01_01: u16 = 33;
const CRC32_TABLE: [u32; 256] = crc32_table();

pub(crate) fn encode_urdf_archive<'a>(
    root: &Path,
    entries: impl IntoIterator<Item = &'a str>,
) -> io::Result<Vec<u8>> {
    let mut archive = Vec::new();
    let mut directory = Vec::new();
    let mut count = 0u16;
    for name in entries {
        let name_len = u16::try_from(name.len()).map_err(zip_limit)?;
        count = count
            .checked_add(1)
            .filter(|count| *count < u16::MAX)
            .ok_or_else(|| zip_limit(()))?;
        let data = fs::read(root.join(name))?;
        let size = zip32(data.len())?;
        let offset = zip32(archive.len())?;
        let crc = !data.iter().fold(!0u32, |crc, &byte| {
            (crc >> 8) ^ CRC32_TABLE[((crc as u8) ^ byte) as usize]
        });

        archive.extend(0x0403_4b50u32.to_le_bytes()); // Local file header
        file_fields(&mut archive, crc, size, name_len);
        archive.extend(name.as_bytes());
        archive.extend(data);

        directory.extend(0x0201_4b50u32.to_le_bytes()); // Central directory file header
        directory.extend(VERSION.to_le_bytes());
        file_fields(&mut directory, crc, size, name_len);
        directory.extend([0; 10]); // Comment length, disk number and file attributes
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let directory_offset = zip32(archive.len())?;
    let directory_size = zip32(directory.len())?;
    zip32(
        archive
            .len()
            .saturating_add(directory.len())
            .saturating_add(22),
    )?;
    archive.extend(directory);
    archive.extend(0x0605_4b50u32.to_le_bytes()); // End of central directory
    archive.extend([0; 4]); // Disk numbers
    archive.extend(count.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(directory_size.to_le_bytes());
    archive.extend(directory_offset.to_le_bytes());
    archive.extend([0; 2]); // Archive comment length
    Ok(archive)
}

fn file_fields(out: &mut Vec<u8>, crc: u32, size: u32, name_len: u16) {
    for field in [VERSION, UTF8_NAME, 0, 0, DOS_DATE_1980_01_01] {
        out.extend(field.to_le_bytes()); // Version, flags, stored method, time, date
    }
    out.extend(crc.to_le_bytes());
    out.extend(size.to_le_bytes()); // Compressed size (stored)
    out.extend(size.to_le_bytes()); // Uncompressed size
    out.extend(name_len.to_le_bytes());
    out.extend([0; 2]); // Extra field length
}

fn zip32(value: usize) -> io::Result<u32> {
    u32::try_from(value)
        .ok()
        .filter(|value| *value < u32::MAX)
        .ok_or_else(|| zip_limit(()))
}

fn zip_limit(_: impl Sized) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "URDF package exceeds ZIP32 limits",
    )
}

const fn crc32_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}
