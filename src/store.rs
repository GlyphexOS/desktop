//! Where the reader's files are: its SD card in a card reader (ext2, read and
//! written directly), or the reader itself over Wi-Fi (its FTP server). The
//! pages of the program work with either through `Files`.

use crate::ext2::{Entry, Fs};
use crate::ftp::Ftp;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::io::Read;

pub trait Files {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>>;
    fn read(&mut self, path: &str) -> Result<Vec<u8>>;
    fn read_ino(&mut self, ino: u32) -> Result<Vec<u8>>;
    fn read_to(&mut self, ino: u32, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>;
    /// The entries of a folder by its number; an error for a file.
    fn read_dir_ino(&mut self, ino: u32) -> Result<Vec<Entry>>;
    fn lookup(&mut self, path: &str) -> Result<Option<u32>>;
    fn exists(&mut self, path: &str) -> bool;
    fn write(&mut self, path: &str, data: &[u8]) -> Result<()>;
    fn write_from(&mut self, path: &str, r: &mut dyn Read, size: u64) -> Result<()>;
    fn mkdir(&mut self, path: &str) -> Result<u32>;
    fn remove(&mut self, path: &str) -> Result<()>;
    fn rename(&mut self, from: &str, to: &str) -> Result<()>;
    fn sync(&mut self) -> Result<()>;
}

impl Files for Fs {
    fn list(&mut self, p: &str) -> Result<Vec<Entry>> { Fs::list(self, p) }
    fn read(&mut self, p: &str) -> Result<Vec<u8>> { Fs::read(self, p) }
    fn read_ino(&mut self, i: u32) -> Result<Vec<u8>> { Fs::read_ino(self, i) }
    fn read_to(&mut self, i: u32, s: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> { Fs::read_to(self, i, s) }
    fn read_dir_ino(&mut self, i: u32) -> Result<Vec<Entry>> { Fs::read_dir_ino(self, i) }
    fn lookup(&mut self, p: &str) -> Result<Option<u32>> { Fs::lookup(self, p) }
    fn exists(&mut self, p: &str) -> bool { Fs::exists(self, p) }
    fn write(&mut self, p: &str, d: &[u8]) -> Result<()> { Fs::write(self, p, d) }
    fn write_from(&mut self, p: &str, r: &mut dyn Read, n: u64) -> Result<()> { Fs::write_from(self, p, r, n) }
    fn mkdir(&mut self, p: &str) -> Result<u32> { Fs::mkdir(self, p) }
    fn remove(&mut self, p: &str) -> Result<()> { Fs::remove(self, p) }
    fn rename(&mut self, a: &str, b: &str) -> Result<()> { Fs::rename(self, a, b) }
    fn sync(&mut self) -> Result<()> { Fs::sync(self) }
}

/// The reader over Wi-Fi. FTP has no inode numbers: every path seen gets one.
pub struct Net {
    pub ftp: Ftp,
    pub host: String,
    paths: HashMap<u32, (String, bool)>,
    nums: HashMap<String, u32>,
}

impl Net {
    pub fn new(ftp: Ftp, host: &str) -> Net {
        Net { ftp, host: host.to_string(), paths: HashMap::new(), nums: HashMap::new() }
    }
    fn num(&mut self, path: &str, dir: bool) -> u32 {
        if let Some(n) = self.nums.get(path) {
            self.paths.insert(*n, (path.to_string(), dir));
            return *n;
        }
        let n = self.paths.len() as u32 + 2;
        self.paths.insert(n, (path.to_string(), dir));
        self.nums.insert(path.to_string(), n);
        n
    }
    fn path(&self, ino: u32) -> Result<(String, bool)> {
        self.paths.get(&ino).cloned().context("that file is not known any more")
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

impl Files for Net {
    fn list(&mut self, p: &str) -> Result<Vec<Entry>> {
        let items = self.ftp.list(p)?;
        Ok(items
            .into_iter()
            .map(|it| {
                let ino = self.num(&join(p, &it.name), it.dir);
                Entry { name: it.name, ino, dir: it.dir, link: false, size: it.size, mtime: 0 }
            })
            .collect())
    }
    fn read(&mut self, p: &str) -> Result<Vec<u8>> { self.ftp.read(p) }
    fn read_ino(&mut self, i: u32) -> Result<Vec<u8>> {
        let (p, _) = self.path(i)?;
        self.ftp.read(&p)
    }
    fn read_to(&mut self, i: u32, s: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let (p, _) = self.path(i)?;
        self.ftp.read_to(&p, s)
    }
    fn read_dir_ino(&mut self, i: u32) -> Result<Vec<Entry>> {
        let (p, dir) = self.path(i)?;
        if !dir {
            anyhow::bail!("{p} is a file")
        }
        self.list(&p)
    }
    fn lookup(&mut self, p: &str) -> Result<Option<u32>> {
        if let Some(n) = self.nums.get(p) {
            return Ok(Some(*n));
        }
        if !self.ftp.exists(p) {
            return Ok(None);
        }
        let dir = self.ftp.is_dir(p);
        Ok(Some(self.num(p, dir)))
    }
    fn exists(&mut self, p: &str) -> bool { self.ftp.exists(p) }
    fn write(&mut self, p: &str, d: &[u8]) -> Result<()> { self.ftp.write_from(p, &mut &d[..]) }
    fn write_from(&mut self, p: &str, r: &mut dyn Read, _n: u64) -> Result<()> { self.ftp.write_from(p, r) }
    fn mkdir(&mut self, p: &str) -> Result<u32> {
        self.ftp.mkdir_all(p)?;
        Ok(self.num(p, true))
    }
    fn remove(&mut self, p: &str) -> Result<()> {
        self.ftp.remove(p)?;
        if let Some(n) = self.nums.remove(p) {
            self.paths.remove(&n);
        }
        Ok(())
    }
    fn rename(&mut self, a: &str, b: &str) -> Result<()> {
        self.ftp.rename(a, b)?;
        if let Some(n) = self.nums.remove(a) {
            self.paths.remove(&n);
        }
        Ok(())
    }
    fn sync(&mut self) -> Result<()> { Ok(()) }
}

/// A card in a card reader, or the reader over Wi-Fi.
pub enum Store {
    Card(Fs),
    Net(Net),
}

impl Store {
    pub fn net(&mut self) -> Option<&mut Net> {
        match self {
            Store::Net(n) => Some(n),
            _ => None,
        }
    }
    fn f(&mut self) -> &mut dyn Files {
        match self {
            Store::Card(f) => f,
            Store::Net(n) => n,
        }
    }
}

impl Files for Store {
    fn list(&mut self, p: &str) -> Result<Vec<Entry>> { self.f().list(p) }
    fn read(&mut self, p: &str) -> Result<Vec<u8>> { self.f().read(p) }
    fn read_ino(&mut self, i: u32) -> Result<Vec<u8>> { self.f().read_ino(i) }
    fn read_to(&mut self, i: u32, s: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> { self.f().read_to(i, s) }
    fn read_dir_ino(&mut self, i: u32) -> Result<Vec<Entry>> { self.f().read_dir_ino(i) }
    fn lookup(&mut self, p: &str) -> Result<Option<u32>> { self.f().lookup(p) }
    fn exists(&mut self, p: &str) -> bool { self.f().exists(p) }
    fn write(&mut self, p: &str, d: &[u8]) -> Result<()> { self.f().write(p, d) }
    fn write_from(&mut self, p: &str, r: &mut dyn Read, n: u64) -> Result<()> { self.f().write_from(p, r, n) }
    fn mkdir(&mut self, p: &str) -> Result<u32> { self.f().mkdir(p) }
    fn remove(&mut self, p: &str) -> Result<()> { self.f().remove(p) }
    fn rename(&mut self, a: &str, b: &str) -> Result<()> { self.f().rename(a, b) }
    fn sync(&mut self) -> Result<()> { self.f().sync() }
}

// ------------------------------------------------------------ remembered readers

/// Readers this computer connected to over Wi-Fi: address and, if the user
/// let it, the FTP password. Kept in the user's own config folder, readable
/// only by them (0600 on Linux and Mac).
#[derive(Clone, Default)]
pub struct Saved {
    pub host: String,
    pub password: String,
    pub remember: bool,
}

fn saved_path() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphexos-desktop").join("readers.txt")
}

pub fn load_saved() -> Saved {
    let t = std::fs::read_to_string(saved_path()).unwrap_or_default();
    let mut s = Saved::default();
    for l in t.lines() {
        match l.split_once('=') {
            Some(("host", v)) => s.host = v.to_string(),
            Some(("password", v)) => {
                use base64::Engine;
                s.password = base64::engine::general_purpose::STANDARD.decode(v).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
                s.remember = true;
            }
            _ => {}
        }
    }
    s
}

pub fn save_saved(s: &Saved) {
    use base64::Engine;
    let p = saved_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut t = format!("# GlyphexOS Desktop: the reader over Wi-Fi\nhost={}\n", s.host);
    if s.remember && !s.password.is_empty() {
        t.push_str(&format!("password={}\n", base64::engine::general_purpose::STANDARD.encode(&s.password)));
    }
    let _ = std::fs::write(&p, t);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}
