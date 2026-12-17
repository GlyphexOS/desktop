//! What can be done with a card: recognise it, copy it, put GlyphexOS or the
//! stock software on it, repair it.

use crate::dev::Dev;
use crate::ext2::{self, Fs};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const SECTOR: u64 = 512;
pub const BOOT_SECTORS: u64 = 49152;
const KERNEL: usize = 2048;
const WAVEFORM: usize = 14336;
const EARLY_DESC: usize = 2040;
const NTX: [u8; 8] = [0xff, 0xf5, 0xaf, 0xff, 0x78, 0x56, 0x34, 0x12];
const UBOOT_LOADS: usize = 9216 * 512;
pub const RELEASE_INI: &str = "https://github.com/GlyphexOS/GlyphexOS/releases/latest/download/glyphexos-update.ini";

/// How far a long job is; also the way to stop it.
#[derive(Clone, Default)]
pub struct Job {
    pub done: Arc<AtomicU64>,
    pub total: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub text: Arc<Mutex<String>>,
}
impl Job {
    pub fn say(&self, t: &str) {
        *self.text.lock().unwrap() = t.to_string();
    }
    pub fn begin(&self, t: &str, total: u64) {
        self.say(t);
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total.max(1), Ordering::Relaxed);
    }
    pub fn add(&self, n: u64) -> Result<()> {
        self.done.fetch_add(n, Ordering::Relaxed);
        if self.stop.load(Ordering::Relaxed) {
            bail!("stopped")
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Glyphex,
    Stock,
    Other,
}
#[derive(Clone, Debug)]
pub struct Info {
    pub kind: Kind,
    pub size: u64,
    pub board: String,
    pub version: String,
    /// boot loader, calibration and waveform are there: GlyphexOS can be installed with this card alone
    pub complete: bool,
    pub free: u64,
    pub fs_size: u64,
}

fn rd(d: &Dev, off: u64, n: usize) -> Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    d.lock().unwrap().read_at(off, &mut v)?;
    Ok(v)
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
/// Partitions of the MBR: type, first sector, sectors.
pub fn partitions(mbr: &[u8]) -> Vec<(u8, u32, u32)> {
    (0..4).map(|i| 446 + i * 16).map(|o| (mbr[o + 4], le32(mbr, o + 8), le32(mbr, o + 12))).filter(|p| p.2 > 0 && p.0 != 0).collect()
}
fn boot_ok(b: &[u8]) -> bool {
    b.len() as u64 >= BOOT_SECTORS * SECTOR && &b[1024 * 512..1024 * 512 + 10] == b"HW CONFIG " && b[(WAVEFORM - 1) * 512 + 0x1F0..][..8] == NTX
}

pub fn identify(d: &Dev) -> Result<Info> {
    let size = d.lock().unwrap().len();
    let boot = rd(d, 0, (BOOT_SECTORS * SECTOR) as usize)?;
    let parts = partitions(&boot);
    let mut i = Info { kind: Kind::Other, size, board: String::new(), version: String::new(), complete: boot_ok(&boot), free: 0, fs_size: 0 };
    if i.complete {
        i.board = "Kobo (NTX board)".into();
    }
    if let Some(p) = parts.first() {
        if let Ok(mut fs) = Fs::open(d, p.1 as u64 * SECTOR) {
            if fs.label() == "glyphex-root" {
                i.kind = Kind::Glyphex;
                i.free = fs.free();
                i.fs_size = fs.size();
                let r = String::from_utf8_lossy(&fs.read("/etc/os-release").unwrap_or_default()).to_string();
                i.version = r.lines().find_map(|l| l.strip_prefix("VERSION_ID=").or(l.strip_prefix("VERSION="))).unwrap_or("").trim_matches('"').to_string();
            } else if i.complete && parts.len() >= 2 {
                i.kind = Kind::Stock;
                if let Ok(v) = fs.read("/usr/local/Kobo/revinfo") {
                    i.version = String::from_utf8_lossy(&v).trim().chars().take(12).collect();
                }
            }
        }
    }
    if i.complete {
        // "E60K02"-like board names are in the calibration block as numbers only: the size of the panel tells the model apart
        if let Some(w) = find(&boot[..0x80000], b"Clara") {
            i.board = String::from_utf8_lossy(&boot[w..w + 8]).to_string();
        }
    }
    Ok(i)
}
fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

// ---------------------------------------------------------------- backup and restore

/// The whole card into one .zip, with the parts GlyphexOS needs next to the image.
pub fn backup(d: &Dev, to: &Path, job: &Job) -> Result<()> {
    let info = identify(d)?;
    let tmp = to.with_extension("zip.part");
    let r = backup_to(d, &tmp, &info, job);
    if r.is_err() {
        std::fs::remove_file(&tmp).ok();
        return r;
    }
    std::fs::rename(&tmp, to)?;
    Ok(())
}
fn backup_to(d: &Dev, tmp: &Path, info: &Info, job: &Job) -> Result<()> {
    let f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(tmp).context("cannot write the backup there")?);
    let mut z = zip::ZipWriter::new(f);
    let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(3)).large_file(true);
    let small = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let boot = rd(d, 0, (BOOT_SECTORS * SECTOR) as usize)?;
    if boot_ok(&boot) {
        z.start_file("boot-area.img", small)?;
        z.write_all(&boot)?;
    }
    if let Ok(w) = wifi_data(d) {
        z.start_file("rtl8189fs.bin", small)?;
        z.write_all(&w)?;
    }
    z.start_file("card.img", opt)?;
    job.begin("Copying the card", info.size);
    let mut h = Sha256::new();
    let mut off = 0;
    let mut buf = vec![0u8; 4 << 20];
    while off < info.size {
        let n = (info.size - off).min(buf.len() as u64) as usize;
        d.lock().unwrap().read_at(off, &mut buf[..n])?;
        h.update(&buf[..n]);
        z.write_all(&buf[..n])?;
        off += n as u64;
        job.add(n as u64)?;
    }
    let sum = hex(&h.finalize());
    z.start_file("backup.json", small)?;
    let kind = match info.kind {
        Kind::Glyphex => "glyphexos",
        Kind::Stock => "stock",
        Kind::Other => "other",
    };
    z.write_all(serde_json::json!({ "format": 1, "kind": kind, "size": info.size, "version": info.version, "sha256": sum, "made_with": concat!("GlyphexOS Desktop ", env!("CARGO_PKG_VERSION")) }).to_string().as_bytes())?;
    job.say("Finishing the file");
    z.finish()?.flush()?;
    Ok(())
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[derive(Clone, Debug)]
pub struct BackupInfo {
    pub kind: String,
    pub size: u64,
    pub version: String,
    pub sha256: String,
    pub has_boot: bool,
    pub has_wifi: bool,
}
pub fn backup_info(p: &Path) -> Result<BackupInfo> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(p)?).context("not a backup made with this program")?;
    let j: serde_json::Value = {
        let mut s = String::new();
        z.by_name("backup.json").context("not a backup made with this program")?.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };
    let (has_boot, has_wifi) = (z.index_for_name("boot-area.img").is_some(), z.index_for_name("rtl8189fs.bin").is_some());
    Ok(BackupInfo { kind: j["kind"].as_str().unwrap_or("").into(), size: j["size"].as_u64().unwrap_or(0), version: j["version"].as_str().unwrap_or("").into(), sha256: j["sha256"].as_str().unwrap_or("").into(), has_boot, has_wifi })
}

/// Write a backup (or a plain image) to a card and read it back.
pub fn restore(from: &Path, d: &Dev, job: &Job) -> Result<()> {
    let is_zip = from.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let card = d.lock().unwrap().len();
    let (size, want) = if is_zip {
        let i = backup_info(from)?;
        (i.size, i.sha256)
    } else {
        (std::fs::metadata(from)?.len(), String::new())
    };
    if size > card {
        // the stock layout ends before the end of most cards: allow a card that is a little smaller if nothing is cut off
        bail!("the backup is of a card of {} and this one only has {}", gb(size), gb(card));
    }
    let mut sum = Sha256::new();
    {
        let mut go = |r: &mut dyn Read| -> Result<()> {
            job.begin("Writing the card", size);
            let mut off = 0;
            let mut buf = vec![0u8; 4 << 20];
            while off < size {
                let n = (size - off).min(buf.len() as u64) as usize;
                r.read_exact(&mut buf[..n]).context("the backup is damaged")?;
                sum.update(&buf[..n]);
                d.lock().unwrap().write_at(off, &buf[..n])?;
                off += n as u64;
                job.add(n as u64)?;
            }
            Ok(())
        };
        if is_zip {
            let mut z = zip::ZipArchive::new(std::fs::File::open(from)?)?;
            go(&mut z.by_name("card.img")?)?;
        } else {
            go(&mut std::fs::File::open(from)?)?;
        }
    }
    let sum = hex(&sum.finalize());
    if !want.is_empty() && want != sum {
        bail!("the backup file is damaged: its contents changed since it was made. The card now holds the damaged copy");
    }
    d.lock().unwrap().flush()?;
    if verify(d, 0, size, job)? != sum {
        bail!("the card does not hold what was written to it: it is probably broken. Use another one");
    }
    Ok(())
}
fn verify(d: &Dev, off0: u64, size: u64, job: &Job) -> Result<String> {
    job.begin("Checking the card", size);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut off = 0;
    while off < size {
        let n = (size - off).min(buf.len() as u64) as usize;
        d.lock().unwrap().read_at(off0 + off, &mut buf[..n])?;
        h.update(&buf[..n]);
        off += n as u64;
        job.add(n as u64)?;
    }
    Ok(hex(&h.finalize()))
}
pub fn gb(n: u64) -> String {
    if n >= 1 << 30 { format!("{:.1} GB", n as f64 / 1e9) } else if n >= 1 << 20 { format!("{:.1} MB", n as f64 / 1e6) } else { format!("{} KB", n.div_ceil(1000)) }
}

// ---------------------------------------------------------------- the parts of the stock card

/// Firmware and tables of the Wi-Fi chip, from the stock driver (GlyphexOS tools/extract-wifi.py).
pub fn wifi_data(d: &Dev) -> Result<Vec<u8>> {
    let mbr = rd(d, 0, 512)?;
    let p = *partitions(&mbr).first().context("no partitions")?;
    let mut fs = Fs::open(d, p.1 as u64 * SECTOR)?;
    if let Ok(b) = fs.read("/lib/firmware/rtl8189fs.bin") {
        if b.starts_with(b"GXWF") {
            return Ok(b); // a GlyphexOS card
        }
    }
    let ko = fs.read("/drivers/mx6sll-ntx/wifi/8189fs.ko").context("the Wi-Fi driver of the stock software is not on this card")?;
    extract_wifi(&ko)
}
fn extract_wifi(d: &[u8]) -> Result<Vec<u8>> {
    let at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).unwrap_or(0);
    let h16 = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()) as usize).unwrap_or(0);
    if d.get(..4) != Some(b"\x7fELF") {
        bail!("the Wi-Fi driver is damaged")
    }
    let (shoff, shent, shnum) = (at(0x20), h16(0x2E), h16(0x30));
    let sec = |i: usize, f: usize| at(shoff + i * shent + f * 4);
    let mut sym = std::collections::HashMap::new();
    for s in 0..shnum {
        if sec(s, 1) != 2 {
            continue;
        }
        let strtab = sec(sec(s, 6), 4);
        for k in 0..sec(s, 5) / 16 {
            let o = sec(s, 4) + k * 16;
            let shndx = h16(o + 14);
            if shndx == 0 || shndx >= shnum {
                continue;
            }
            let n0 = strtab + at(o);
            let n1 = d[n0..].iter().position(|b| *b == 0).unwrap_or(0) + n0;
            sym.insert(String::from_utf8_lossy(&d[n0..n1]).to_string(), (sec(shndx, 4) + at(o + 4), at(o + 8)));
        }
    }
    let want = ["FW_NIC", "MAC_REG", "PHY_REG", "AGC_TAB", "RadioA", "PHY_REG_PG"];
    let mut b = b"GXWF".to_vec();
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&(want.len() as u32).to_le_bytes());
    for w in want {
        let (o, mut n) = *sym.get(&format!("Array_MP_8188F_{w}")).with_context(|| format!("{w} is missing in the Wi-Fi driver"))?;
        if w == "FW_NIC" {
            n = at(sym.get("ArrayLength_MP_8188F_FW_NIC").context("the Wi-Fi driver is an unknown version")?.0);
            if h16(o) & 0xFFF0 != 0x88F0 {
                bail!("the Wi-Fi firmware is for another chip")
            }
        }
        let data = d.get(o..o + n).context("the Wi-Fi driver is damaged")?;
        let mut name = [0u8; 24];
        name[..w.len()].copy_from_slice(w.as_bytes());
        b.extend_from_slice(&name);
        b.extend_from_slice(&(n as u32).to_le_bytes());
        b.extend_from_slice(data);
        while b.len() % 4 != 0 {
            b.push(0)
        }
    }
    Ok(b)
}

/// What an installation needs from the owner's own reader.
pub struct Parts {
    pub boot: Vec<u8>,
    pub wifi: Option<Vec<u8>>,
}
pub fn parts_of_backup(p: &Path) -> Result<Parts> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(p)?).context("not a backup made with this program")?;
    let mut boot = vec![];
    z.by_name("boot-area.img").context("this backup has no boot area: is it of a Kobo card?")?.read_to_end(&mut boot)?;
    if !boot_ok(&boot) {
        bail!("the boot area in this backup is not from a Kobo Clara HD")
    }
    let mut wifi = vec![];
    let wifi = z.by_name("rtl8189fs.bin").ok().and_then(|mut f| f.read_to_end(&mut wifi).ok().map(|_| wifi));
    Ok(Parts { boot, wifi })
}
pub fn parts_of_card(d: &Dev) -> Result<Parts> {
    let boot = rd(d, 0, (BOOT_SECTORS * SECTOR) as usize)?;
    if !boot_ok(&boot) {
        bail!("this card has no Kobo boot area. Choose the backup of your original card")
    }
    Ok(Parts { boot, wifi: wifi_data(d).ok() })
}

// ---------------------------------------------------------------- releases

#[derive(Clone, Debug, Default)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
}
pub fn latest() -> Result<Release> {
    let t = ureq::get(RELEASE_INI).call().context("github.com cannot be reached")?.body_mut().read_to_string()?;
    let get = |k: &str| t.lines().find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|x| x.1.trim().to_string())).unwrap_or_default();
    let r = Release { version: get("version"), url: get("url"), sha256: get("sha256"), size: get("size").parse().unwrap_or(0), notes: get("notes") };
    if r.version.is_empty() || !r.url.starts_with("https://") {
        bail!("the release information cannot be read")
    }
    Ok(r)
}
pub fn download(r: &Release, to: &Path, job: &Job) -> Result<()> {
    if let Ok(b) = std::fs::read(to) {
        if hex(&Sha256::digest(&b)) == r.sha256 {
            return Ok(());
        }
    }
    job.begin(&format!("Loading GlyphexOS {}", r.version), r.size);
    let mut resp = ureq::get(&r.url).call().context("the download does not start")?;
    let mut rd = resp.body_mut().with_config().limit(1 << 30).reader();
    let mut data = Vec::with_capacity(r.size as usize);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = rd.read(&mut buf).context("the download broke off")?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        job.add(n as u64)?;
    }
    if hex(&Sha256::digest(&data)) != r.sha256 {
        bail!("the download is damaged; try again")
    }
    std::fs::write(to, data)?;
    Ok(())
}

// ---------------------------------------------------------------- installing

struct System {
    version: String,
    kernel: Vec<u8>,
    files: Vec<(String, Vec<u8>)>,
}
fn load_system(gxu: &Path) -> Result<System> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(gxu)?).context("not a GlyphexOS update file (.gxu)")?;
    let mut read = |n: &str| -> Result<Vec<u8>> {
        let mut v = vec![];
        z.by_name(n).with_context(|| format!("{n} is missing in the update file"))?.read_to_end(&mut v)?;
        Ok(v)
    };
    let kernel = read("kernel.bin")?;
    if kernel.len() < 0x30 || le32(&kernel, 0x24) != 0x016F2818 || kernel.len() > UBOOT_LOADS {
        bail!("the kernel in the update file is damaged")
    }
    let ini = String::from_utf8_lossy(&read("update.ini")?).to_string();
    let version = ini.lines().find_map(|l| l.strip_prefix("version = ")).unwrap_or("?").to_string();
    let mut files = vec![];
    for l in String::from_utf8_lossy(&read("manifest.txt")?).lines() {
        let mut p = l.splitn(3, ' ');
        let (Some(sum), Some(_), Some(rel)) = (p.next(), p.next(), p.next()) else { continue };
        let data = read(&format!("files/{rel}"))?;
        if hex(&Sha256::digest(&data)) != sum {
            bail!("{rel} is damaged in the update file")
        }
        files.push((rel.to_string(), data));
    }
    Ok(System { version, kernel, files })
}
fn put_kernel(boot: &mut [u8], kernel: &[u8]) {
    let max = (WAVEFORM - 1 - KERNEL) * 512;
    let k = KERNEL * 512;
    let old = le32(boot, k + 0x2C) as usize;
    let end = if old > 0 && old <= max { old } else { 0 }.max(kernel.len()).div_ceil(512) * 512;
    boot[k..k + end].fill(0);
    boot[k..k + kernel.len()].copy_from_slice(kernel);
    let h = (KERNEL - 1) * 512 + 0x1F0;
    boot[h..h + 8].copy_from_slice(&NTX);
    boot[h + 8..h + 12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
    boot[h + 12..h + 16].fill(0);
}
fn early_descriptor(boot: &mut [u8], fs: &mut Fs) -> Result<()> {
    let (b, n) = fs.extent("/var/log/early.log")?;
    let (lba, cnt) = (BOOT_SECTORS as u32 + b * 8, n * 8);
    let o = EARLY_DESC * 512;
    boot[o..o + 512].fill(0);
    boot[o..o + 8].copy_from_slice(b"GLXEARLY");
    for (i, v) in [1, lba, cnt, lba ^ cnt ^ 0x474C5845].iter().enumerate() {
        boot[o + 8 + i * 4..o + 12 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    Ok(())
}

/// A new GlyphexOS card: everything on it is replaced.
pub fn install(d: &Dev, parts: &Parts, gxu: &Path, job: &Job) -> Result<String> {
    job.say("Reading GlyphexOS");
    let sys = load_system(gxu)?;
    let size = d.lock().unwrap().len();
    if size < 1_900_000_000 {
        bail!("the card is too small: 2 GB at least")
    }
    let base = BOOT_SECTORS * SECTOR;
    let root = ((size - base) / (1 << 20) * (1 << 20)).min(u32::MAX as u64 * 512);
    let mut boot = parts.boot[..(base as usize)].to_vec();
    put_kernel(&mut boot, &sys.kernel);
    boot[446..510].fill(0);
    boot[446..462].copy_from_slice(&[0, 0xfe, 0xff, 0xff, 0x83, 0xfe, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
    boot[454..458].copy_from_slice(&(BOOT_SECTORS as u32).to_le_bytes());
    boot[458..462].copy_from_slice(&((root / 512) as u32).to_le_bytes());
    boot[510..512].copy_from_slice(&[0x55, 0xAA]);
    // the old start of the card goes first: a card that was half written does not look like a good one
    d.lock().unwrap().write_at(0, &[0u8; 4096])?;
    job.begin("Making the file system", 1000);
    ext2::format(d, base, root, "glyphex-root", |f| {
        job.done.store((f * 1000.0) as u64, Ordering::Relaxed);
    })?;
    let mut fs = Fs::open(d, base)?;
    fs.init_root()?;
    // two files the kernel writes to directly: in one piece, so first
    let mut early = b"(early log: the GlyphexOS kernel has not written here yet)\n".to_vec();
    early.resize(256 * 1024, b'\n');
    fs.write("/var/log/early.log", &early)?;
    let mut panic = b"(no crash recorded)\n".to_vec();
    panic.resize(1 << 20, b'\n');
    fs.write("/var/log/panic.log", &panic)?;
    write_system(&mut fs, &sys, job)?;
    for (n, b) in [("fstab", &include_bytes!("../assets/fstab")[..]), ("glyphex.conf", include_bytes!("../assets/glyphex.conf")), ("hostname", include_bytes!("../assets/hostname"))] {
        fs.write(&format!("/etc/{n}"), b)?;
    }
    for f in ["Books", "Apps", "Homes", "Readers", "Fonts", "Notes/Books", "Sketches", "Dictionaries", ".config", ".local/share", ".cache"] {
        fs.mkdir(&format!("/home/reader/{f}"))?;
    }
    for f in ["/dev", "/proc", "/tmp", "/mnt", "/bin", "/lib", "/var/lib/glyphex", "/var/log"] {
        fs.mkdir(f)?;
    }
    if let Some(w) = &parts.wifi {
        fs.write("/lib/firmware/rtl8189fs.bin", w)?;
    }
    early_descriptor(&mut boot, &mut fs)?;
    fs.sync()?;
    job.begin("Writing the kernel", boot.len() as u64);
    write_checked(d, &boot, job)?;
    Ok(sys.version)
}
fn write_system(fs: &mut Fs, sys: &System, job: &Job) -> Result<()> {
    job.begin("Copying the system", sys.files.iter().map(|f| f.1.len() as u64).sum());
    for (rel, data) in &sys.files {
        fs.write(&format!("/{rel}"), data)?;
        job.add(data.len() as u64)?;
    }
    Ok(())
}
fn write_checked(d: &Dev, boot: &[u8], job: &Job) -> Result<()> {
    // the first sectors last: they are what makes the card start
    for (k, c) in boot.chunks(1 << 20).enumerate().collect::<Vec<_>>().into_iter().rev() {
        d.lock().unwrap().write_at((k as u64) << 20, c)?;
        job.add(c.len() as u64)?;
    }
    d.lock().unwrap().flush()?;
    if rd(d, 0, boot.len())? != boot {
        bail!("the card does not hold what was written to it: it is probably broken. Use another one")
    }
    Ok(())
}

/// Put the files of a version back (or a newer one on), and leave books, apps and settings alone.
pub fn repair(d: &Dev, gxu: &Path, job: &Job) -> Result<String> {
    job.say("Reading GlyphexOS");
    let sys = load_system(gxu)?;
    let mut boot = rd(d, 0, (BOOT_SECTORS * SECTOR) as usize)?;
    if !boot_ok(&boot) {
        bail!("the boot area of this card is damaged. Install GlyphexOS anew with the backup of your original card, after copying your files from it")
    }
    let p = partitions(&boot)[0];
    let mut fs = Fs::open(d, p.1 as u64 * 512)?;
    // files the old system had and the new one does not
    if let Ok(old) = fs.read("/usr/share/glyphex/system-files.txt") {
        for l in String::from_utf8_lossy(&old).lines() {
            let rel = l.trim_start_matches('/');
            if (rel.starts_with("usr/") || rel.starts_with("boot/")) && !rel.contains("..") && !sys.files.iter().any(|f| f.0 == rel) {
                fs.remove(&format!("/{rel}"))?;
            }
        }
    }
    write_system(&mut fs, &sys, job)?;
    // a half-finished update on the reader must not be continued over this
    fs.remove("/var/lib/glyphex/update")?;
    fs.sync()?;
    put_kernel(&mut boot, &sys.kernel);
    if fs.extent("/var/log/early.log").is_ok() {
        early_descriptor(&mut boot, &mut fs)?;
    }
    job.begin("Writing the kernel", boot.len() as u64);
    write_checked(d, &boot, job)?;
    Ok(sys.version)
}

pub fn open_fs(d: &Dev) -> Result<Fs> {
    let mbr = rd(d, 0, 2048)?;
    if mbr[1080..1082] == [0x53, 0xef] {
        return Fs::open(d, 0); // a bare file system without a partition table
    }
    let p = *partitions(&mbr[..512]).first().context("no partitions on this card")?;
    Fs::open(d, p.1 as u64 * 512)
}

/// The books on the user partition (FAT) of a stock card, copied to a folder.
pub fn stock_books(d: &Dev, to: &Path, job: &Job) -> Result<usize> {
    let mbr = rd(d, 0, 512)?;
    let p = *partitions(&mbr).iter().find(|p| matches!(p.0, 0x0B | 0x0C | 0x0E)).context("no partition with books on this card")?;
    struct Win {
        d: Dev,
        base: u64,
        len: u64,
        at: u64,
        buf: Vec<u8>,
        from: u64,
    }
    const PIECE: u64 = 1 << 16;
    impl Read for Win {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            if self.at >= self.len || b.is_empty() {
                return Ok(0);
            }
            let start = self.at / PIECE * PIECE;
            if self.buf.is_empty() || self.from != start {
                self.buf.resize((self.len - start).min(PIECE) as usize, 0);
                self.from = start;
                self.d.lock().unwrap().read_at(self.base + start, &mut self.buf).map_err(std::io::Error::other)?;
            }
            let o = (self.at - start) as usize;
            let n = (self.buf.len() - o).min(b.len());
            b[..n].copy_from_slice(&self.buf[o..o + n]);
            self.at += n as u64;
            Ok(n)
        }
    }
    impl Write for Win {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read only"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl std::io::Seek for Win {
        fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
            self.at = match p {
                std::io::SeekFrom::Start(x) => x,
                std::io::SeekFrom::Current(x) => (self.at as i64 + x) as u64,
                std::io::SeekFrom::End(x) => (self.len as i64 + x) as u64,
            };
            Ok(self.at)
        }
    }
    let w = Win { d: d.clone(), base: p.1 as u64 * 512, len: p.2 as u64 * 512, at: 0, buf: vec![], from: 0 };
    let fs = fatfs::FileSystem::new(w, fatfs::FsOptions::new().update_accessed_date(false))?;
    job.begin("Copying the books", 1);
    fn walk<T: fatfs::ReadWriteSeek>(d: fatfs::Dir<T>, to: &Path, rel: &str, n: &mut usize, job: &Job) -> Result<()> {
        for e in d.iter() {
            let e = e?;
            let name = e.file_name();
            if name.starts_with('.') {
                continue;
            }
            if e.is_dir() {
                walk(e.to_dir(), to, &format!("{rel}{name}/"), n, job)?;
            } else if is_book(&name) {
                let p = to.join(rel);
                std::fs::create_dir_all(&p)?;
                job.say(&format!("Copying {name}"));
                std::io::copy(&mut e.to_file(), &mut std::fs::File::create(p.join(&name))?)?;
                *n += 1;
                job.add(0)?;
            }
        }
        Ok(())
    }
    let mut n = 0;
    walk(fs.root_dir(), to, "", &mut n, job)?;
    Ok(n)
}
pub fn is_book(n: &str) -> bool {
    let l = n.to_lowercase();
    ["epub", "kepub", "mobi", "azw3", "azw", "pdf", "cbz", "cbr", "fb2", "txt", "html", "rtf"].iter().any(|e| l.ends_with(&format!(".{e}"))) || l.ends_with(".fb2.zip")
}
