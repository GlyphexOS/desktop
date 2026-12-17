//! Disks: finding card readers, and reading and writing a card sector by sector.
//!
//! Writing to a disk needs administrator rights. On Linux and macOS the program
//! starts a second copy of itself with those rights and talks to it over a
//! connection on this computer only, protected by a random word; the window
//! itself never runs as root. On Windows the whole program asks for them.

use anyhow::{bail, Context, Result};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub trait BlockDev: Send {
    fn len(&self) -> u64;
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<()>;
    fn write_at(&mut self, off: u64, buf: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
}
pub type Dev = Arc<Mutex<Box<dyn BlockDev>>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    pub path: String,
    pub name: String,
    pub size: u64,
}

// ---------------------------------------------------------------- files and raw disks

pub struct FileDev {
    f: File,
    len: u64,
}
impl FileDev {
    pub fn open(path: &Path, write: bool, len: Option<u64>) -> Result<Self> {
        let f = OpenOptions::new().read(true).write(write).open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let len = match len {
            Some(l) => l,
            None => {
                let mut g = f.try_clone()?;
                g.seek(SeekFrom::End(0))?
            }
        };
        Ok(FileDev { f, len })
    }
}
impl BlockDev for FileDev {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<()> {
        // raw disks on macOS and Windows only take whole sectors
        let (a, b) = (off / 512 * 512, (off + buf.len() as u64).div_ceil(512) * 512);
        self.f.seek(SeekFrom::Start(a))?;
        if a == off && b == off + buf.len() as u64 {
            self.f.read_exact(buf).with_context(|| format!("read error at {off}"))?;
        } else {
            let mut t = vec![0u8; (b.min(self.len) - a) as usize];
            self.f.read_exact(&mut t).with_context(|| format!("read error at {off}"))?;
            buf.copy_from_slice(&t[(off - a) as usize..(off - a) as usize + buf.len()]);
        }
        Ok(())
    }
    fn write_at(&mut self, off: u64, buf: &[u8]) -> Result<()> {
        if off + buf.len() as u64 > self.len {
            bail!("write past the end of the card");
        }
        let (a, b) = (off / 512 * 512, (off + buf.len() as u64).div_ceil(512) * 512);
        if a == off && b == off + buf.len() as u64 {
            self.f.seek(SeekFrom::Start(a))?;
            self.f.write_all(buf).with_context(|| format!("write error at {off}"))?;
        } else {
            let mut t = vec![0u8; (b.min(self.len) - a) as usize];
            self.read_at(a, &mut t)?;
            t[(off - a) as usize..(off - a) as usize + buf.len()].copy_from_slice(buf);
            self.f.seek(SeekFrom::Start(a))?;
            self.f.write_all(&t).with_context(|| format!("write error at {off}"))?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        self.f.flush()?;
        self.f.sync_all().ok();
        #[cfg(target_os = "linux")]
        unsafe {
            // forget what is cached, so a check reads the card and not the memory
            use std::os::fd::AsRawFd;
            unsafe extern "C" {
                fn ioctl(fd: i32, req: std::ffi::c_ulong, ...) -> i32;
                fn posix_fadvise(fd: i32, off: i64, len: i64, advice: i32) -> i32;
            }
            ioctl(self.f.as_raw_fd(), 0x1261);
            posix_fadvise(self.f.as_raw_fd(), 0, 0, 4);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the copy with administrator rights

pub struct Remote {
    s: std::net::TcpStream,
    len: u64,
}
impl Remote {
    fn call(&mut self, op: u8, off: u64, n: u64, data: &[u8], out: &mut [u8]) -> Result<u64> {
        let mut h = [0u8; 17];
        h[0] = op;
        h[1..9].copy_from_slice(&off.to_le_bytes());
        h[9..17].copy_from_slice(&n.to_le_bytes());
        self.s.write_all(&h)?;
        self.s.write_all(data)?;
        let mut r = [0u8; 9];
        self.s.read_exact(&mut r).context("the helper with administrator rights has stopped")?;
        let v = u64::from_le_bytes(r[1..9].try_into().unwrap());
        if r[0] != 0 {
            let mut m = vec![0u8; v as usize];
            self.s.read_exact(&mut m)?;
            bail!("{}", String::from_utf8_lossy(&m));
        }
        if op == b'r' {
            self.s.read_exact(out)?;
        }
        Ok(v)
    }
}
impl BlockDev for Remote {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<()> {
        let n = buf.len() as u64;
        self.call(b'r', off, n, &[], buf).map(|_| ())
    }
    fn write_at(&mut self, off: u64, buf: &[u8]) -> Result<()> {
        self.call(b'w', off, buf.len() as u64, buf, &mut []).map(|_| ())
    }
    fn flush(&mut self) -> Result<()> {
        self.call(b'f', 0, 0, &[], &mut []).map(|_| ())
    }
}

/// The other end: `glyphexos-desktop --helper <port> <word> <disk>` (started with administrator rights).
pub fn helper(port: &str, word: &str, disk: &str) -> Result<()> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port.parse()?))?;
    s.set_nodelay(true)?;
    let w = word.as_bytes();
    s.write_all(&(w.len() as u32).to_le_bytes())?;
    s.write_all(w)?;
    let mut d = match list().into_iter().find(|x| x.path == disk).context("that disk is not a card reader").and_then(|x| open_direct(&x)) {
        Ok(d) => d,
        Err(e) => {
            s.write_all(&u64::MAX.to_le_bytes())?;
            let m = format!("{e:#}");
            s.write_all(&(m.len() as u64).to_le_bytes())?;
            s.write_all(m.as_bytes())?;
            return Ok(());
        }
    };
    s.write_all(&d.len().to_le_bytes())?;
    serve(s, &mut *d)
}
fn serve(mut s: std::net::TcpStream, d: &mut dyn BlockDev) -> Result<()> {
    loop {
        let mut h = [0u8; 17];
        if s.read_exact(&mut h).is_err() {
            d.flush().ok();
            return Ok(()); // the window was closed
        }
        let (off, n) = (u64::from_le_bytes(h[1..9].try_into().unwrap()), u64::from_le_bytes(h[9..17].try_into().unwrap()));
        if n > 64 << 20 {
            bail!("too much at once");
        }
        let mut buf = vec![0u8; n as usize];
        let r = match h[0] {
            b'r' => d.read_at(off, &mut buf),
            b'w' => {
                s.read_exact(&mut buf)?;
                d.write_at(off, &buf)
            }
            b'f' => d.flush(),
            _ => bail!("bad request"),
        };
        match r {
            Ok(()) => {
                s.write_all(&[0])?;
                s.write_all(&n.to_le_bytes())?;
                if h[0] == b'r' {
                    s.write_all(&buf)?;
                }
            }
            Err(e) => {
                let m = format!("{e:#}");
                s.write_all(&[1])?;
                s.write_all(&(m.len() as u64).to_le_bytes())?;
                s.write_all(m.as_bytes())?;
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_elevated(disk: &Disk) -> Result<Box<dyn BlockDev>> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port().to_string();
    let mut r = [0u8; 24];
    File::open("/dev/urandom")?.read_exact(&mut r)?;
    let word: String = r.iter().map(|b| format!("{b:02x}")).collect();
    let me = std::env::var("APPIMAGE").map(std::path::PathBuf::from).unwrap_or(std::env::current_exe()?);
    let me = me.to_string_lossy().to_string();
    #[cfg(target_os = "linux")]
    let mut child = std::process::Command::new("pkexec").args([&me, "--helper", &port, &word, &disk.path]).spawn().context("pkexec is needed to get access to the card (package polkit)")?;
    #[cfg(target_os = "macos")]
    let mut child = std::process::Command::new("osascript")
        .args(["-e", &format!("do shell script \"'{}' --helper {} {} {}\" with administrator privileges with prompt \"GlyphexOS Desktop needs access to the card.\"", me.replace('\'', ""), port, word, disk.path)])
        .spawn()?;
    l.set_nonblocking(true)?;
    loop {
        match l.accept() {
            Ok((mut s, _)) => {
                s.set_nonblocking(false)?;
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(std::time::Duration::from_secs(120)))?;
                let mut n = [0u8; 4];
                s.read_exact(&mut n)?;
                let n = u32::from_le_bytes(n) as usize;
                if n != word.len() {
                    continue;
                }
                let mut w = vec![0u8; n];
                s.read_exact(&mut w)?;
                if w != word.as_bytes() {
                    continue;
                }
                let mut len = [0u8; 8];
                s.read_exact(&mut len)?;
                let len = u64::from_le_bytes(len);
                if len == u64::MAX {
                    let mut n = [0u8; 8];
                    s.read_exact(&mut n)?;
                    let mut m = vec![0u8; u64::from_le_bytes(n) as usize];
                    s.read_exact(&mut m)?;
                    bail!("{}", String::from_utf8_lossy(&m));
                }
                // a slow card can take minutes until everything is really written
                s.set_read_timeout(Some(std::time::Duration::from_secs(1800)))?;
                return Ok(Box::new(Remote { s, len }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if let Some(st) = child.try_wait()? {
                    if !st.success() {
                        bail!("no permission to open the card");
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Open a card for reading and writing; asks for the administrator password if that is needed.
pub fn open(disk: &Disk) -> Result<Dev> {
    let d = match open_direct(disk) {
        Ok(d) => d,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Err(_) => open_elevated(disk)?,
        #[cfg(windows)]
        Err(e) => return Err(e),
    };
    Ok(Arc::new(Mutex::new(d)))
}
pub fn open_image(path: &Path, write: bool) -> Result<Dev> {
    Ok(Arc::new(Mutex::new(Box::new(FileDev::open(path, write, None)?))))
}

fn open_direct(disk: &Disk) -> Result<Box<dyn BlockDev>> {
    #[cfg(target_os = "linux")]
    {
        let f = FileDev::open(Path::new(&disk.path), true, Some(disk.size))?;
        for l in std::fs::read_to_string("/proc/mounts").unwrap_or_default().lines() {
            let mut p = l.split(' ');
            let (dev, at) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
            if dev.starts_with(&disk.path) {
                let at = at.replace("\\040", " ");
                let ok = std::process::Command::new("umount").arg(&at).status().map(|s| s.success()).unwrap_or(false);
                if !ok {
                    bail!("{at} is in use; close the programs that use the card");
                }
            }
        }
        Ok(Box::new(f))
    }
    #[cfg(target_os = "macos")]
    {
        let raw = disk.path.replace("/dev/disk", "/dev/rdisk");
        std::process::Command::new("diskutil").args(["unmountDisk", &disk.path]).output().ok();
        Ok(Box::new(FileDev::open(Path::new(&raw), true, Some(disk.size))?))
    }
    #[cfg(windows)]
    {
        win::lock_volumes(&disk.path);
        Ok(Box::new(FileDev::open(Path::new(&disk.path), true, Some(disk.size)).context("Windows did not allow access to the card. Close Explorer windows that show it and try again.")?))
    }
}

// ---------------------------------------------------------------- which disks there are

/// Removable disks between 2 and 256 GB: card readers. Never the disk the system runs from.
pub fn list() -> Vec<Disk> {
    let mut out = list_os();
    out.retain(|d| d.size >= 1_900_000_000 && d.size <= 256_000_000_000);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[cfg(target_os = "linux")]
fn list_os() -> Vec<Disk> {
    let rd = |p: String| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut out = vec![];
    for e in std::fs::read_dir("/sys/block").into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        let b = format!("/sys/block/{n}");
        let link = std::fs::read_link(&b).map(|l| l.to_string_lossy().to_string()).unwrap_or_default();
        let usb = link.contains("/usb");
        if !(n.starts_with("sd") || n.starts_with("mmcblk")) || n.contains("boot") || !(usb || rd(format!("{b}/removable")) == "1" || n.starts_with("mmcblk")) {
            continue;
        }
        let path = format!("/dev/{n}");
        // a USB disk that holds the running system is none of ours
        let sys = mounts.lines().any(|l| {
            let mut p = l.split(' ');
            p.next().unwrap_or("").starts_with(&path) && matches!(p.next().unwrap_or(""), "/" | "/home" | "/boot" | "/usr" | "/var" | "/boot/efi" | "/efi")
        });
        let size = rd(format!("{b}/size")).parse::<u64>().unwrap_or(0) * 512;
        if sys || size == 0 {
            continue;
        }
        let name = format!("{} {}", rd(format!("{b}/device/vendor")), rd(format!("{b}/device/model")));
        let name = name.trim().to_string();
        out.push(Disk { path, name: if name.is_empty() { rd(format!("{b}/device/name")) } else { name }, size });
    }
    out
}

#[cfg(target_os = "macos")]
fn list_os() -> Vec<Disk> {
    let mut out = vec![];
    let l = std::process::Command::new("diskutil").args(["list", "physical"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    for d in l.lines().filter(|l| l.starts_with("/dev/disk")).filter_map(|l| l.split(' ').next()) {
        let i = std::process::Command::new("diskutil").args(["info", d]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let get = |k: &str| i.lines().find(|l| l.trim_start().starts_with(k)).and_then(|l| l.split_once(':')).map(|x| x.1.trim().to_string()).unwrap_or_default();
        // the slot of a MacBook counts as internal, so ask for the kind of medium
        if !(get("Removable Media").starts_with("Removable") || get("Protocol") == "Secure Digital" || get("Device Location") == "External") || get("Virtual") == "Yes" {
            continue;
        }
        let size = get("Disk Size").split('(').nth(1).and_then(|s| s.split(' ').next().map(|s| s.to_string())).and_then(|s| s.parse().ok()).unwrap_or(0);
        out.push(Disk { path: d.to_string(), name: get("Device / Media Name"), size });
    }
    out
}

#[cfg(windows)]
fn list_os() -> Vec<Disk> {
    use std::os::windows::process::CommandExt;
    // removable or USB disks, not the one Windows starts from
    let ps = "Get-Disk | Where-Object { ($_.BusType -in 'USB','SD','MMC') -and -not $_.IsBoot -and -not $_.IsSystem } | ForEach-Object { \"$($_.Number)|$($_.FriendlyName)|$($_.Size)\" }";
    let o = std::process::Command::new("powershell").args(["-NoProfile", "-Command", ps]).creation_flags(0x0800_0000).output();
    let o = o.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    o.lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.trim().split('|').collect();
            (p.len() == 3).then(|| Disk { path: format!("\\\\.\\PhysicalDrive{}", p[0]), name: p[1].to_string(), size: p[2].parse().unwrap_or(0) })
        })
        .collect()
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    unsafe extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *mut c_void, disp: u32, flags: u32, tmpl: Handle) -> Handle;
        fn DeviceIoControl(h: Handle, code: u32, inb: *const c_void, inl: u32, outb: *mut c_void, outl: u32, ret: *mut u32, ov: *mut c_void) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }
    /// Take the drive letters of this disk away from Windows while we work. The
    /// handles stay open until the program ends: that is what keeps them locked.
    pub fn lock_volumes(disk: &str) {
        let Some(want) = disk.rsplit("PhysicalDrive").next().and_then(|s| s.parse::<u32>().ok()) else { return };
        for l in b'D'..=b'Z' {
            let name: Vec<u16> = format!("\\\\.\\{}:", l as char).encode_utf16().chain([0]).collect();
            unsafe {
                let h = CreateFileW(name.as_ptr(), 0xC000_0000, 3, std::ptr::null_mut(), 3, 0, std::ptr::null_mut());
                if h as isize == -1 {
                    continue;
                }
                let mut num = [0u32; 3]; // STORAGE_DEVICE_NUMBER: type, disk, partition
                let mut got = 0u32;
                let ok = DeviceIoControl(h, 0x002D_1080, std::ptr::null(), 0, num.as_mut_ptr() as *mut c_void, 12, &mut got, std::ptr::null_mut());
                if ok != 0 && num[1] == want {
                    DeviceIoControl(h, 0x0009_0018, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut());
                    DeviceIoControl(h, 0x0009_0020, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut());
                } else {
                    CloseHandle(h);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remote_reads_and_writes() {
        let p = std::env::temp_dir().join(format!("gxd-remote-{}.img", std::process::id()));
        std::fs::write(&p, vec![7u8; 1 << 20]).unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let q = p.clone();
        let t = std::thread::spawn(move || {
            let mut d = FileDev::open(&q, true, None).unwrap();
            serve(std::net::TcpStream::connect(a).unwrap(), &mut d).unwrap();
        });
        let mut r = Remote { s: l.accept().unwrap().0, len: 1 << 20 };
        let mut b = vec![0u8; 1000];
        r.read_at(300, &mut b).unwrap();
        assert!(b.iter().all(|x| *x == 7));
        r.write_at(700, &[9; 600]).unwrap(); // not whole sectors
        r.read_at(699, &mut b[..602]).unwrap();
        assert!(b[0] == 7 && b[1] == 9 && b[600] == 9 && b[601] == 7);
        assert!(r.write_at((1 << 20) - 10, &[1; 20]).is_err()); // past the end, and it goes on working
        r.flush().unwrap();
        r.read_at(0, &mut b).unwrap();
        drop(r);
        t.join().unwrap();
        std::fs::remove_file(p).ok();
    }
}
