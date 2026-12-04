//! A folder as one `.zip`, streamed: nothing is written to disk and nothing is compressed.
//!
//! Entries are *stored* (photos and videos are compressed already), so the exact size of the
//! archive is known before the first byte is sent: the browser shows real progress and the
//! download has a Content-Length like any file. The CRC of each file is computed while it is
//! sent and written in a data descriptor after it (general purpose bit 3).
//! Limits of the classic format, checked up front: under 4 GB in all, at most 65 535 entries.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_ENTRIES: usize = 65_535;
pub const MAX_TOTAL: u64 = 0xFFFF_FFFF;

#[derive(Debug, Clone)]
pub struct Entry {
    /// Path inside the archive, with `/`; directories end with `/`.
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub dir: bool,
    pub dos_time: u16,
    pub dos_date: u16,
}

#[derive(Debug)]
pub struct Folder {
    pub entries: Vec<Entry>,
    /// Symlinks and special files left out (never followed: a link could point anywhere).
    pub skipped: usize,
}

const LOCAL: u64 = 30;
const DESCRIPTOR: u64 = 16;
const CENTRAL: u64 = 46;
const END: u64 = 22;

impl Folder {
    /// Walk `dir` (not following symlinks), sorted by name so the archive is the same every time.
    pub fn scan(dir: &Path) -> io::Result<Folder> {
        let root = dir.file_name().map(|n| clean(&n.to_string_lossy())).filter(|n| !n.is_empty()).unwrap_or_else(|| "folder".into());
        let mut f = Folder { entries: vec![], skipped: 0 };
        f.walk(dir, &root)?;
        if f.entries.len() > MAX_ENTRIES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} has more than {MAX_ENTRIES} files and folders", dir.display())));
        }
        if f.len() > MAX_TOTAL {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is 4 GB or more: share its files or subfolders separately", dir.display())));
        }
        Ok(f)
    }

    fn walk(&mut self, dir: &Path, prefix: &str) -> io::Result<()> {
        let meta = fs::symlink_metadata(dir)?;
        let (t, d) = dos_time(meta.modified().ok());
        self.entries.push(Entry { name: format!("{prefix}/"), path: dir.to_path_buf(), size: 0, dir: true, dos_time: t, dos_date: d });
        let mut children: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
        children.sort_by_key(|c| c.file_name());
        for c in children {
            let ft = c.file_type()?;
            let name = clean(&c.file_name().to_string_lossy());
            if name.is_empty() {
                self.skipped += 1;
                continue;
            }
            let path = c.path();
            if ft.is_dir() {
                self.walk(&path, &format!("{prefix}/{name}"))?;
            } else if ft.is_file() {
                let m = c.metadata()?;
                let (t, d) = dos_time(m.modified().ok());
                self.entries.push(Entry { name: format!("{prefix}/{name}"), path, size: m.len(), dir: false, dos_time: t, dos_date: d });
            } else {
                self.skipped += 1;
            }
            if self.entries.len() > MAX_ENTRIES {
                return Ok(()); // scan() reports it
            }
        }
        Ok(())
    }

    pub fn files(&self) -> usize {
        self.entries.iter().filter(|e| !e.dir).count()
    }

    /// The archive's exact length in bytes.
    pub fn len(&self) -> u64 {
        self.entries
            .iter()
            .map(|e| {
                let n = e.name.len() as u64;
                LOCAL + n + e.size + if e.dir { 0 } else { DESCRIPTOR } + CENTRAL + n
            })
            .sum::<u64>()
            + END
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Write the whole archive to `w`. Fails if a file changed size since `scan`, so a
    /// half-right archive is never passed off as complete.
    pub fn write_to(&self, w: &mut dyn Write) -> io::Result<u64> {
        let mut out = Counter { w, n: 0 };
        let mut central = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        for e in &self.entries {
            let offset = out.n as u32;
            let flags: u16 = if e.dir { 1 << 11 } else { (1 << 11) | (1 << 3) }; // UTF-8 names; sizes after the data
            let mut h = Vec::with_capacity(30 + e.name.len());
            h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            h.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
            h.extend_from_slice(&flags.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // stored
            h.extend_from_slice(&e.dos_time.to_le_bytes());
            h.extend_from_slice(&e.dos_date.to_le_bytes());
            h.extend_from_slice(&[0u8; 12]); // crc, sizes: in the descriptor (0 for a folder)
            h.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(e.name.as_bytes());
            out.write_all(&h)?;
            let mut crc = Crc::new();
            if !e.dir {
                let mut file = fs::File::open(&e.path)?;
                let mut left = e.size;
                while left > 0 {
                    let want = buf.len().min(left as usize);
                    let got = file.read(&mut buf[..want])?;
                    if got == 0 {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, format!("{} shrank while it was sent", e.name)));
                    }
                    crc.update(&buf[..got]);
                    out.write_all(&buf[..got])?;
                    left -= got as u64;
                }
                let mut d = Vec::with_capacity(16);
                d.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
                d.extend_from_slice(&crc.value().to_le_bytes());
                d.extend_from_slice(&(e.size as u32).to_le_bytes());
                d.extend_from_slice(&(e.size as u32).to_le_bytes());
                out.write_all(&d)?;
            }
            let c = &mut central;
            c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            c.extend_from_slice(&(3u16 << 8 | 20).to_le_bytes()); // made by Unix, 2.0
            c.extend_from_slice(&20u16.to_le_bytes());
            c.extend_from_slice(&flags.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&e.dos_time.to_le_bytes());
            c.extend_from_slice(&e.dos_date.to_le_bytes());
            c.extend_from_slice(&crc.value().to_le_bytes());
            c.extend_from_slice(&(e.size as u32).to_le_bytes());
            c.extend_from_slice(&(e.size as u32).to_le_bytes());
            c.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            c.extend_from_slice(&[0u8; 8]); // extra, comment, disk, internal attributes
            let mode: u32 = if e.dir { 0o040755 } else { 0o100644 };
            c.extend_from_slice(&(mode << 16 | if e.dir { 0x10 } else { 0 }).to_le_bytes());
            c.extend_from_slice(&offset.to_le_bytes());
            c.extend_from_slice(e.name.as_bytes());
        }
        let cd_offset = out.n as u32;
        out.write_all(&central)?;
        let count = self.entries.len() as u16;
        let mut end = Vec::with_capacity(22);
        end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        end.extend_from_slice(&[0u8; 4]); // this disk, disk with the directory
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&(central.len() as u32).to_le_bytes());
        end.extend_from_slice(&cd_offset.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        out.write_all(&end)?;
        Ok(out.n)
    }
}

struct Counter<'a> {
    w: &'a mut dyn Write,
    n: u64,
}

impl Write for Counter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let k = self.w.write(b)?;
        self.n += k as u64;
        Ok(k)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// One path component as it goes in the archive: no separators, no control characters,
/// never `.` or `..`, at most 200 characters (unzip tools trust these names).
pub fn clean(raw: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\')).take(200).collect();
    let s = s.trim().to_string();
    if s.chars().all(|c| c == '.') {
        String::new()
    } else {
        s
    }
}

/// MS-DOS time and date (UTC: Charon carries no time-zone database), clamped to 1980–2107.
pub fn dos_time(t: Option<SystemTime>) -> (u16, u16) {
    let secs = t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0).max(315_532_800); // 1980-01-01
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil(days);
    let y = y.clamp(1980, 2107);
    let time = (((rem / 3600) << 11) | ((rem % 3600 / 60) << 5) | ((rem % 60) / 2)) as u16;
    let date = (((y - 1980) as u16) << 9) | ((m as u16) << 5) | (d as u16);
    (time, date)
}

/// Days since 1970-01-01 to (year, month, day), Howard Hinnant's algorithm.
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// CRC-32 (IEEE), the one zip uses.
pub struct Crc(u32);

const fn table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLE: [u32; 256] = table();

impl Crc {
    pub fn new() -> Crc {
        Crc(0xFFFF_FFFF)
    }
    pub fn update(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = TABLE[((self.0 ^ x as u32) & 0xFF) as usize] ^ (self.0 >> 8);
        }
    }
    pub fn value(&self) -> u32 {
        !self.0
    }
}

impl Default for Crc {
    fn default() -> Self {
        Crc::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        let mut c = Crc::new();
        c.update(b"123456789");
        assert_eq!(c.value(), 0xCBF4_3926);
    }

    #[test]
    fn dates() {
        // 2026-12-05 13:45:30 UTC
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_796_478_330);
        let (time, date) = dos_time(Some(t));
        assert_eq!((date >> 9, date >> 5 & 15, date & 31), (46, 12, 5));
        assert_eq!((time >> 11, time >> 5 & 63, (time & 31) * 2), (13, 45, 30));
        assert_eq!(dos_time(None).1, 1 << 5 | 1, "before 1980 becomes 1980-01-01");
    }

    #[test]
    fn names_inside_the_archive() {
        assert_eq!(clean(".."), "");
        assert_eq!(clean("a\\b/c"), "abc");
        assert_eq!(clean("Tatil fotoğrafları"), "Tatil fotoğrafları");
        assert_eq!(clean("x\ny"), "xy");
    }

    #[test]
    fn archive_length_is_exact_and_symlinks_are_left_out() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("Fotoğraflar");
        fs::create_dir_all(root.join("boş")).unwrap();
        fs::create_dir_all(root.join("alt")).unwrap();
        fs::write(root.join("a.txt"), "merhaba").unwrap();
        fs::write(root.join("alt/b.bin"), vec![7u8; 200_000]).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("link")).unwrap();
        let f = Folder::scan(&root).unwrap();
        assert_eq!(f.files(), 2);
        assert_eq!(f.skipped, 1, "the symlink is not followed");
        let names: Vec<_> = f.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Fotoğraflar/", "Fotoğraflar/a.txt", "Fotoğraflar/alt/", "Fotoğraflar/alt/b.bin", "Fotoğraflar/boş/"]);
        let mut out = vec![];
        let n = f.write_to(&mut out).unwrap();
        assert_eq!(n, f.len());
        assert_eq!(out.len() as u64, f.len());
        assert_eq!(&out[..4], b"PK\x03\x04");
        assert_eq!(&out[out.len() - 22..out.len() - 18], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([out[out.len() - 12], out[out.len() - 11]]), 5);
    }

    #[test]
    fn a_file_that_shrinks_fails_the_download() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.txt"), "0123456789").unwrap();
        let f = Folder::scan(d.path()).unwrap();
        fs::write(d.path().join("a.txt"), "01").unwrap();
        assert!(f.write_to(&mut vec![]).is_err());
    }
}
