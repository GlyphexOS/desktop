//! The reader over Wi-Fi: a small FTP client for GlyphexOS's own FTP server
//! (userspace/net/ftp.c in GlyphexOS). Files, and with `SITE GX` the settings
//! of the running system, which are applied at once.

use anyhow::{Context, Result, anyhow, bail};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Ftp {
    r: BufReader<TcpStream>,
    w: TcpStream,
    host: String,
    pub info: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

const TIMEOUT: Duration = Duration::from_secs(25);

impl Ftp {
    /// Connect and log in. `host` is "192.168.1.177" or "reader.local:2121".
    pub fn connect(host: &str, password: &str) -> Result<Ftp> {
        let addr = if host.contains(':') { host.to_string() } else { format!("{host}:21") };
        let sa = addr.to_socket_addrs().with_context(|| format!("{addr} is not an address"))?.next().context("no address")?;
        let s = TcpStream::connect_timeout(&sa, Duration::from_secs(8)).with_context(|| format!("the reader does not answer at {addr} (Wi-Fi on? FTP server on?)"))?;
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        let w = s.try_clone()?;
        let mut f = Ftp { r: BufReader::new(s), w, host: sa.ip().to_string(), info: vec![] };
        let (c, t) = f.reply()?;
        if c != 220 {
            bail!("this is not the reader's FTP server: {t}")
        }
        let (c, t) = f.cmd("USER desktop")?;
        if c == 331 {
            let (c, t) = f.cmd(&format!("PASS {password}"))?;
            if c != 230 {
                bail!(if c == 530 { "wrong password".to_string() } else { t })
            }
        } else if c != 230 {
            bail!("{t}")
        }
        f.cmd("TYPE I")?;
        f.cmd("OPTS UTF8 ON").ok();
        let (c, t) = f.cmd("SITE GX INFO")?;
        if c == 200 {
            f.info = t.lines().filter_map(|l| l.trim().split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        }
        Ok(f)
    }

    pub fn info(&self, k: &str) -> String {
        self.info.iter().find(|(a, _)| a == k).map(|x| x.1.clone()).unwrap_or_default()
    }

    fn reply(&mut self) -> Result<(u32, String)> {
        let mut text = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            if self.r.read_line(&mut line)? == 0 {
                bail!("the reader closed the connection")
            }
            let l = line.trim_end_matches(['\r', '\n']);
            let coded = l.len() >= 4 && l.as_bytes()[..3].iter().all(|b| b.is_ascii_digit()) && matches!(l.as_bytes()[3], b' ' | b'-');
            let code: u32 = if coded { l[..3].parse().unwrap_or(0) } else { 0 };
            let body = if coded { &l[4..] } else { l };
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(body.trim());
            if coded && l.as_bytes()[3] == b' ' {
                return Ok((code, text));
            }
        }
    }

    fn cmd(&mut self, line: &str) -> Result<(u32, String)> {
        self.w.write_all(format!("{line}\r\n").as_bytes())?;
        self.reply()
    }

    fn ok(&mut self, line: &str) -> Result<String> {
        let (c, t) = self.cmd(line)?;
        if (200..400).contains(&c) {
            Ok(t)
        } else {
            Err(anyhow!("{t}"))
        }
    }

    fn data(&mut self) -> Result<TcpStream> {
        let (c, t) = self.cmd("EPSV")?;
        let port = if c == 229 {
            t.split("|||").nth(1).and_then(|x| x.split('|').next()).and_then(|p| p.parse::<u16>().ok()).context("bad EPSV reply")?
        } else {
            let (c, t) = self.cmd("PASV")?;
            if c != 227 {
                bail!("{t}")
            }
            let nums: Vec<u16> = t.split(|ch: char| !ch.is_ascii_digit()).filter(|x| !x.is_empty()).filter_map(|x| x.parse().ok()).collect();
            if nums.len() < 6 {
                bail!("bad PASV reply")
            }
            nums[nums.len() - 2] * 256 + nums[nums.len() - 1]
        };
        let s = TcpStream::connect_timeout(&format!("{}:{port}", self.host).parse()?, Duration::from_secs(8))?;
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        Ok(s)
    }

    pub fn list(&mut self, path: &str) -> Result<Vec<Item>> {
        let mut d = self.data()?;
        let (c, t) = self.cmd(&format!("MLSD {path}"))?;
        if c >= 400 {
            bail!("{path}: {t}")
        }
        let mut buf = String::new();
        d.read_to_string(&mut buf)?;
        drop(d);
        self.reply()?;
        let mut out = vec![];
        for l in buf.lines() {
            let Some((facts, name)) = l.split_once("; ") else { continue };
            if name == "." || name == ".." {
                continue;
            }
            let mut it = Item { name: name.to_string(), dir: false, size: 0 };
            for f in facts.split(';') {
                match f.split_once('=') {
                    Some(("type", v)) => it.dir = v.eq_ignore_ascii_case("dir"),
                    Some(("size", v)) => it.size = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
            out.push(it);
        }
        out.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(out)
    }

    pub fn read_to(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut d = self.data()?;
        let (c, t) = self.cmd(&format!("RETR {path}"))?;
        if c >= 400 {
            bail!("{path}: {t}")
        }
        let mut b = vec![0u8; 64 * 1024];
        loop {
            let n = d.read(&mut b)?;
            if n == 0 {
                break;
            }
            sink(&b[..n])?;
        }
        drop(d);
        let (c, t) = self.reply()?;
        if c >= 400 {
            bail!("{path}: {t}")
        }
        Ok(())
    }

    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let mut v = vec![];
        self.read_to(path, &mut |b| {
            v.extend_from_slice(b);
            Ok(())
        })?;
        Ok(v)
    }

    pub fn write_from(&mut self, path: &str, r: &mut dyn Read) -> Result<()> {
        if let Some((dir, _)) = path.rsplit_once('/') {
            self.mkdir_all(dir)?;
        }
        let mut d = self.data()?;
        let (c, t) = self.cmd(&format!("STOR {path}"))?;
        if c >= 400 {
            bail!("{path}: {t}")
        }
        std::io::copy(r, &mut d)?;
        d.flush()?;
        drop(d);
        let (c, t) = self.reply()?;
        if c >= 400 {
            bail!("{path}: {t}")
        }
        Ok(())
    }

    pub fn exists(&mut self, path: &str) -> bool {
        self.cmd(&format!("MLST {path}")).map(|(c, _)| c < 400).unwrap_or(false)
    }

    pub fn is_dir(&mut self, path: &str) -> bool {
        self.cmd(&format!("MLST {path}")).map(|(c, t)| c < 400 && t.contains("type=dir")).unwrap_or(false)
    }

    pub fn mkdir_all(&mut self, path: &str) -> Result<()> {
        let mut cur = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur.push('/');
            cur.push_str(part);
            if !self.is_dir(&cur) {
                self.ok(&format!("MKD {cur}"))?;
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> Result<()> {
        if self.is_dir(path) {
            for e in self.list(path)? {
                self.remove(&format!("{}/{}", path.trim_end_matches('/'), e.name))?;
            }
            self.ok(&format!("RMD {path}"))?;
        } else {
            self.ok(&format!("DELE {path}"))?;
        }
        Ok(())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        if let Some((dir, _)) = to.rsplit_once('/') {
            self.mkdir_all(dir)?;
        }
        let (c, t) = self.cmd(&format!("RNFR {from}"))?;
        if c != 350 {
            bail!("{from}: {t}")
        }
        self.ok(&format!("RNTO {to}"))?;
        Ok(())
    }

    /// Change a setting; applied at once, like in Settings on the reader.
    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let (c, t) = self.cmd(&format!("SITE GX SET {key} {value}"))?;
        if c != 200 {
            bail!("{key}: {t}")
        }
        Ok(())
    }

    pub fn rescan(&mut self) {
        self.cmd("SITE GX RESCAN").ok();
    }

}

impl Drop for Ftp {
    fn drop(&mut self) {
        let _ = self.w.write_all(b"QUIT\r\n");
    }
}
