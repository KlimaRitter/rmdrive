//! Uncompressed zip files of a document's files, with a size that is known
//! before the zip is made (so file sizes in raw mode are exact).

pub const END_RECORD: u64 = 22;

/// The size of a stored zip holding files with these names and sizes.
pub fn stored_size<'a>(files: impl Iterator<Item = (&'a str, u64)>) -> u64 {
    let mut size = END_RECORD;
    for (name, len) in files {
        size += 30 + 46 + 2 * name.len() as u64 + len;
    }
    size
}

/// DOS date and time from a Unix timestamp, in UTC (as the Python version
/// does), no earlier than 1980.
pub fn dos_datetime(timestamp: f64) -> (u16, u16) {
    let secs = timestamp.max(315532800.0) as i64; // 1980-01-01
    let dt = time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let date = (((dt.year() - 1980) as u16) << 9) | ((dt.month() as u16) << 5) | dt.day() as u16;
    let tm = ((dt.hour() as u16) << 11) | ((dt.minute() as u16) << 5) | (dt.second() as u16 / 2);
    (date, tm)
}

pub fn write_stored(files: &[(String, Vec<u8>)], timestamp: f64) -> Vec<u8> {
    let (date, tm) = dos_datetime(timestamp);
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32fast::hash(data);
        let flags: u16 = if name.is_ascii() { 0 } else { 0x800 };
        let header = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes()); // version made by
            }
            h.extend(20u16.to_le_bytes()); // version needed
            h.extend(flags.to_le_bytes());
            h.extend(0u16.to_le_bytes()); // stored
            h.extend(tm.to_le_bytes());
            h.extend(date.to_le_bytes());
            h.extend(crc.to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central {
                h.extend(0u16.to_le_bytes()); // comment
                h.extend(0u16.to_le_bytes()); // disk
                h.extend(0u16.to_le_bytes()); // internal attributes
                h.extend((0o600u32 << 16).to_le_bytes()); // external attributes
                h.extend(offset.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(header(0x04034b50, false));
        out.extend(data);
        central.extend(header(0x02014b50, true));
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend(central);
    out.extend(0x06054b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend(cd_size.to_le_bytes());
    out.extend(cd_offset.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// Read every file of a zip.
pub fn read_all(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|_| "not a zip file".to_string())?;
    let mut files = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        files.push((name, buf));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_predicted_and_readable() {
        let files = vec![("a.content".to_string(), b"{}".to_vec()), ("a/ü.rm".to_string(), vec![1, 2, 3])];
        let data = write_stored(&files, 1.7e9);
        assert_eq!(data.len() as u64, stored_size(files.iter().map(|(n, d)| (n.as_str(), d.len() as u64))));
        assert_eq!(read_all(&data).unwrap(), files);
    }
}
