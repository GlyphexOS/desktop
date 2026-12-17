//! The ext2 file system of a GlyphexOS card: made, read and changed here, so
//! nothing has to be installed on Windows or macOS. Also reads the ext4 of the
//! stock firmware (extents), never writes it.

use crate::dev::Dev;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;

const ROOT: u32 = 2;
pub const DIR: u16 = 0x4000;
pub const REG: u16 = 0x8000;
pub const LNK: u16 = 0xA000;

fn r16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn r32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn w16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes())
}
fn w32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes())
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub ino: u32,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    #[allow(dead_code)]
    pub mtime: u32,
}

pub struct Fs {
    dev: Dev,
    base: u64,
    sb: Vec<u8>,
    gd: Vec<u8>,
    bs: usize,
    gdsize: usize,
    isize: usize,
    ngroups: u32,
    bpg: u32,
    ipg: u32,
    pub read_only: bool,
    cache: BTreeMap<u32, (Vec<u8>, bool)>, // metadata blocks; true = changed
    hint: u32,
}

fn sparse(g: u32) -> bool {
    let p = |mut n: u32, b: u32| {
        while n % b == 0 {
            n /= b
        }
        n == 1
    };
    g <= 1 || p(g, 3) || p(g, 5) || p(g, 7)
}
fn now() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0)
}

/// Make a file system like `mke2fs -t ext2 -b 4096 -I 128 -i 16384 -O none,filetype,sparse_super`.
pub fn format(dev: &Dev, base: u64, len: u64, label: &str, mut progress: impl FnMut(f32)) -> Result<()> {
    let bs = 4096u64;
    let mut blocks = (len / bs) as u32;
    let bpg = 32768u32;
    let mut groups = blocks.div_ceil(bpg);
    let ipg = 8192u32;
    let itb = ipg * 128 / 4096;
    let gdb = (groups * 32).div_ceil(4096);
    // a last group too small for its own tables is left out
    let rest = blocks % bpg;
    if rest != 0 && rest < itb + gdb + 3 + 50 {
        blocks -= rest;
        groups -= 1;
    }
    let mut sb = vec![0u8; 1024];
    let mut uuid = [0u8; 16];
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    uuid.copy_from_slice(&sha2_16(&t.to_le_bytes()));
    uuid[6] = uuid[6] & 0x0F | 0x40;
    uuid[8] = uuid[8] & 0x3F | 0x80;
    let mut gd = vec![0u8; (gdb * 4096) as usize];
    let mut free = 0u32;
    let d = &mut *dev.lock().unwrap();
    let zero = vec![0u8; (itb * 4096) as usize];
    for g in 0..groups {
        let start = g * bpg;
        let n = (blocks - start).min(bpg);
        let meta = if sparse(g) { 1 + gdb } else { 0 };
        let (bb, ib, it) = (start + meta, start + meta + 1, start + meta + 2);
        let used = meta + 2 + itb;
        let o = (g * 32) as usize;
        w32(&mut gd, o, bb);
        w32(&mut gd, o + 4, ib);
        w32(&mut gd, o + 8, it);
        w16(&mut gd, o + 12, (n - used) as u16);
        w16(&mut gd, o + 14, if g == 0 { (ipg - 10) as u16 } else { ipg as u16 });
        free += n - used;
        let mut bm = vec![0u8; 4096];
        for i in (0..used).chain(n..32768) {
            bm[(i / 8) as usize] |= 1 << (i % 8);
        }
        let mut im = vec![0u8; 4096];
        if g == 0 {
            im[0] = 0xFF;
            im[1] = 0x03; // the ten reserved inodes
        }
        im[(ipg / 8) as usize..].fill(0xFF);
        d.write_at(base + bb as u64 * bs, &bm)?;
        d.write_at(base + ib as u64 * bs, &im)?;
        d.write_at(base + it as u64 * bs, &zero)?;
        progress(g as f32 / groups as f32);
    }
    w32(&mut sb, 0, ipg * groups);
    w32(&mut sb, 4, blocks);
    w32(&mut sb, 12, free);
    w32(&mut sb, 16, ipg * groups - 10);
    w32(&mut sb, 20, 0);
    w32(&mut sb, 24, 2);
    w32(&mut sb, 28, 2);
    w32(&mut sb, 32, bpg);
    w32(&mut sb, 36, bpg);
    w32(&mut sb, 40, ipg);
    w32(&mut sb, 48, now());
    w16(&mut sb, 54, 0xFFFF);
    w16(&mut sb, 56, 0xEF53);
    w16(&mut sb, 58, 1);
    w16(&mut sb, 60, 1);
    w32(&mut sb, 64, now());
    w32(&mut sb, 76, 1);
    w32(&mut sb, 84, 11);
    w16(&mut sb, 88, 128);
    w32(&mut sb, 96, 2); // filetype
    w32(&mut sb, 100, 1); // sparse_super
    sb[104..120].copy_from_slice(&uuid);
    let l = label.as_bytes();
    sb[120..120 + l.len().min(16)].copy_from_slice(&l[..l.len().min(16)]);
    w32(&mut sb, 264, now());
    for g in 0..groups {
        if sparse(g) {
            let mut b = vec![0u8; 4096];
            let mut s = sb.clone();
            w16(&mut s, 90, g as u16);
            let at = if g == 0 { 1024 } else { 0 };
            b[at..at + 1024].copy_from_slice(&s);
            if g == 0 {
                // the first 1024 bytes belong to nobody
                d.write_at(base + 1024, &b[1024..])?;
            } else {
                d.write_at(base + (g * bpg) as u64 * bs, &b)?;
            }
            d.write_at(base + (g * bpg + 1) as u64 * bs, &gd)?;
        }
    }
    Ok(())
}
fn sha2_16(b: &[u8]) -> [u8; 16] {
    use sha2::Digest;
    sha2::Sha256::digest(b)[..16].try_into().unwrap()
}

impl Fs {
    pub fn open(dev: &Dev, base: u64) -> Result<Fs> {
        let mut sb = vec![0u8; 1024];
        dev.lock().unwrap().read_at(base + 1024, &mut sb)?;
        if r16(&sb, 56) != 0xEF53 {
            bail!("no ext2 file system here");
        }
        let bs = 1024usize << r32(&sb, 24);
        let inc = r32(&sb, 96);
        let ro = inc & !0x2 != 0 || r32(&sb, 100) & !0x3 != 0 || r32(&sb, 92) & 0x4 != 0;
        if inc & !(0x2 | 0x40 | 0x80 | 0x200 | 0x4) != 0 {
            bail!("a file system with features this program does not know (0x{inc:x})");
        }
        let gdsize = if inc & 0x80 != 0 { r16(&sb, 254) as usize } else { 32 };
        let bpg = r32(&sb, 32);
        let blocks = r32(&sb, 4);
        let ngroups = (blocks - r32(&sb, 20)).div_ceil(bpg);
        let mut gd = vec![0u8; (ngroups as usize * gdsize).div_ceil(bs) * bs];
        dev.lock().unwrap().read_at(base + ((r32(&sb, 20) as u64 + 1) * bs as u64), &mut gd)?;
        Ok(Fs { dev: dev.clone(), base, bs, gdsize, isize: if r32(&sb, 76) == 0 { 128 } else { r16(&sb, 88) as usize }, ngroups, bpg, ipg: r32(&sb, 40), sb, gd, read_only: ro, cache: BTreeMap::new(), hint: 0 })
    }
    pub fn label(&self) -> String {
        String::from_utf8_lossy(&self.sb[120..136]).trim_end_matches('\0').to_string()
    }
    pub fn size(&self) -> u64 {
        r32(&self.sb, 4) as u64 * self.bs as u64
    }
    pub fn free(&self) -> u64 {
        r32(&self.sb, 12) as u64 * self.bs as u64
    }

    // ------------------------------------------------ blocks
    fn at(&self, b: u32) -> u64 {
        self.base + b as u64 * self.bs as u64
    }
    fn block(&mut self, b: u32) -> Result<&mut Vec<u8>> {
        if !self.cache.contains_key(&b) {
            if self.cache.len() > 4000 {
                self.write_back()?;
                self.cache.clear();
            }
            let mut v = vec![0u8; self.bs];
            let at = self.at(b);
            self.dev.lock().unwrap().read_at(at, &mut v)?;
            self.cache.insert(b, (v, false));
        }
        Ok(&mut self.cache.get_mut(&b).unwrap().0)
    }
    fn dirty(&mut self, b: u32) {
        if let Some(e) = self.cache.get_mut(&b) {
            e.1 = true
        }
    }
    fn fresh(&mut self, b: u32) {
        self.cache.insert(b, (vec![0u8; self.bs], true));
    }
    fn write_back(&mut self) -> Result<()> {
        let (base, bs) = (self.base, self.bs as u64);
        let mut d = self.dev.lock().unwrap();
        for (b, (v, ch)) in self.cache.iter_mut() {
            if *ch {
                d.write_at(base + *b as u64 * bs, v)?;
                *ch = false;
            }
        }
        Ok(())
    }
    /// Write everything that changed. Call it when done.
    pub fn sync(&mut self) -> Result<()> {
        if self.read_only {
            return Ok(());
        }
        self.write_back()?;
        w32(&mut self.sb, 48, now());
        let mut d = self.dev.lock().unwrap();
        d.write_at(self.base + 1024, &self.sb)?;
        d.write_at(self.base + self.bs as u64, &self.gd)?;
        d.flush()
    }

    fn gdo(&self, g: u32, o: usize) -> u32 {
        r32(&self.gd, g as usize * self.gdsize + o)
    }
    fn alloc_block(&mut self) -> Result<u32> {
        let first = self.hint / self.bpg;
        for k in 0..self.ngroups + 1 {
            let g = (first + k) % self.ngroups;
            let o = g as usize * self.gdsize + 12;
            if r16(&self.gd, o) == 0 {
                continue;
            }
            let n = (r32(&self.sb, 4) - g * self.bpg).min(self.bpg);
            let from = if k == 0 { self.hint % self.bpg } else { 0 };
            let bb = self.gdo(g, 0);
            let bm = self.block(bb)?;
            let mut found = None;
            let mut i = from;
            while i < n {
                if i % 8 == 0 && bm[(i / 8) as usize] == 0xFF {
                    i += 8;
                    continue;
                }
                if bm[(i / 8) as usize] >> (i % 8) & 1 == 0 {
                    found = Some(i);
                    break;
                }
                i += 1;
            }
            if let Some(i) = found {
                bm[(i / 8) as usize] |= 1 << (i % 8);
                self.dirty(bb);
                let v = r16(&self.gd, o) - 1;
                w16(&mut self.gd, o, v);
                let f = r32(&self.sb, 12) - 1;
                w32(&mut self.sb, 12, f);
                let b = g * self.bpg + i + r32(&self.sb, 20);
                self.hint = b + 1;
                return Ok(b);
            }
        }
        bail!("the card is full")
    }
    fn free_block(&mut self, b: u32) -> Result<()> {
        if b == 0 {
            return Ok(());
        }
        let x = b - r32(&self.sb, 20);
        let (g, i) = (x / self.bpg, x % self.bpg);
        let bb = self.gdo(g, 0);
        let bm = self.block(bb)?;
        if bm[(i / 8) as usize] >> (i % 8) & 1 == 1 {
            bm[(i / 8) as usize] &= !(1 << (i % 8));
            self.dirty(bb);
            let o = g as usize * self.gdsize + 12;
            let v = r16(&self.gd, o) + 1;
            w16(&mut self.gd, o, v);
            let f = r32(&self.sb, 12) + 1;
            w32(&mut self.sb, 12, f);
        }
        self.cache.remove(&b);
        self.hint = self.hint.min(b);
        Ok(())
    }
    fn alloc_inode(&mut self, dir: bool, near: u32) -> Result<u32> {
        let first = (near - 1) / self.ipg;
        for k in 0..self.ngroups {
            let g = (first + k) % self.ngroups;
            let o = g as usize * self.gdsize + 14;
            if r16(&self.gd, o) == 0 {
                continue;
            }
            let ib = self.gdo(g, 4);
            let ipg = self.ipg;
            let lo = if g == 0 { 10 } else { 0 };
            let bm = self.block(ib)?;
            if let Some(i) = (lo..ipg).find(|i| bm[(i / 8) as usize] >> (i % 8) & 1 == 0) {
                bm[(i / 8) as usize] |= 1 << (i % 8);
                self.dirty(ib);
                let v = r16(&self.gd, o) - 1;
                w16(&mut self.gd, o, v);
                let f = r32(&self.sb, 16) - 1;
                w32(&mut self.sb, 16, f);
                if dir {
                    let v = r16(&self.gd, o + 2) + 1;
                    w16(&mut self.gd, o + 2, v);
                }
                return Ok(g * self.ipg + i + 1);
            }
        }
        bail!("too many files on the card")
    }

    // ------------------------------------------------ inodes
    fn inode_at(&self, ino: u32) -> (u32, usize) {
        let (g, i) = ((ino - 1) / self.ipg, (ino - 1) % self.ipg);
        let o = i as usize * self.isize;
        (self.gdo(g, 8) + (o / self.bs) as u32, o % self.bs)
    }
    fn inode(&mut self, ino: u32) -> Result<Vec<u8>> {
        let (b, o) = self.inode_at(ino);
        Ok(self.block(b)?[o..o + 128].to_vec())
    }
    fn put_inode(&mut self, ino: u32, v: &[u8]) -> Result<()> {
        let (b, o) = self.inode_at(ino);
        self.block(b)?[o..o + 128].copy_from_slice(v);
        self.dirty(b);
        Ok(())
    }
    fn size_of(i: &[u8]) -> u64 {
        r32(i, 4) as u64 | if r16(i, 0) & 0xF000 == REG { (r32(i, 108) as u64) << 32 } else { 0 }
    }

    /// The blocks of a file, in order; 0 = a hole.
    fn blocks_of(&mut self, i: &[u8]) -> Result<Vec<u32>> {
        let n = Self::size_of(i).div_ceil(self.bs as u64) as usize;
        let mut out = vec![];
        if r32(i, 32) & 0x80000 != 0 {
            out = vec![0; n];
            self.extents(&i[40..100].to_vec(), &mut out, 0)?;
            return Ok(out);
        }
        for k in 0..12 {
            out.push(r32(i, 40 + k * 4));
        }
        for lvl in 1..4u32 {
            if out.len() >= n {
                break;
            }
            let b = r32(i, 40 + (11 + lvl as usize) * 4);
            self.indirect(b, lvl, n, &mut out)?;
        }
        out.truncate(n);
        out.resize(n, 0);
        Ok(out)
    }
    fn indirect(&mut self, b: u32, lvl: u32, n: usize, out: &mut Vec<u32>) -> Result<()> {
        let per = self.bs / 4;
        if b == 0 {
            let k = per.pow(lvl);
            let k = k.min(n.saturating_sub(out.len()));
            out.resize(out.len() + k, 0);
            return Ok(());
        }
        let v = self.block(b)?.clone();
        for k in 0..per {
            if out.len() >= n {
                break;
            }
            let x = r32(&v, k * 4);
            if lvl == 1 {
                out.push(x)
            } else {
                self.indirect(x, lvl - 1, n, out)?
            }
        }
        Ok(())
    }
    fn extents(&mut self, node: &[u8], out: &mut Vec<u32>, depth: u32) -> Result<()> {
        if r16(node, 0) != 0xF30A || depth > 5 {
            bail!("damaged extent tree");
        }
        let n = r16(node, 2) as usize;
        for k in 0..n {
            let e = 12 + k * 12;
            if r16(node, 6) == 0 {
                let (l, len, b) = (r32(node, e) as usize, r16(node, e + 4) as usize, r32(node, e + 8));
                let init = len <= 32768;
                let len = if init { len } else { len - 32768 };
                for q in 0..len {
                    if l + q < out.len() && init {
                        out[l + q] = b + q as u32;
                    }
                }
            } else {
                let v = self.block(r32(node, e + 4))?.clone();
                self.extents(&v, out, depth + 1)?;
            }
        }
        Ok(())
    }
    /// Give an inode these data blocks (it has none yet); returns how many blocks the tables took.
    fn set_blocks(&mut self, i: &mut [u8], blocks: &[u32]) -> Result<u32> {
        let per = self.bs / 4;
        for k in 0..12 {
            w32(i, 40 + k * 4, blocks.get(k).copied().unwrap_or(0));
        }
        let mut rest = if blocks.len() > 12 { &blocks[12..] } else { &[] };
        let mut extra = 0;
        for lvl in 1..4u32 {
            let cap = per.pow(lvl);
            let part = &rest[..rest.len().min(cap)];
            rest = &rest[part.len()..];
            let b = if part.is_empty() { 0 } else { self.make_indirect(part, lvl, &mut extra)? };
            w32(i, 40 + (11 + lvl as usize) * 4, b);
        }
        Ok(extra)
    }
    fn make_indirect(&mut self, part: &[u32], lvl: u32, extra: &mut u32) -> Result<u32> {
        let b = self.alloc_block()?;
        *extra += 1;
        let per = self.bs / 4;
        let mut v = vec![0u8; self.bs];
        for (k, c) in part.chunks(per.pow(lvl - 1)).enumerate() {
            let x = if lvl == 1 { c[0] } else { self.make_indirect(c, lvl - 1, extra)? };
            w32(&mut v, k * 4, x);
        }
        self.cache.insert(b, (v, true));
        Ok(b)
    }
    fn free_data(&mut self, i: &mut [u8]) -> Result<()> {
        if r16(i, 0) & 0xF000 == LNK && r32(i, 28) == 0 {
            return Ok(());
        }
        for b in self.blocks_of(i)? {
            self.free_block(b)?;
        }
        for lvl in 1..4u32 {
            let b = r32(i, 40 + (11 + lvl as usize) * 4);
            self.free_indirect(b, lvl)?;
        }
        i[40..100].fill(0);
        w32(i, 4, 0);
        w32(i, 28, 0);
        Ok(())
    }
    fn free_indirect(&mut self, b: u32, lvl: u32) -> Result<()> {
        if b == 0 {
            return Ok(());
        }
        if lvl > 1 {
            let v = self.block(b)?.clone();
            for k in 0..self.bs / 4 {
                self.free_indirect(r32(&v, k * 4), lvl - 1)?;
            }
        }
        self.free_block(b)
    }

    // ------------------------------------------------ folders
    pub fn read_dir_ino(&mut self, ino: u32) -> Result<Vec<Entry>> {
        let i = self.inode(ino)?;
        if r16(&i, 0) & 0xF000 != DIR {
            bail!("not a folder");
        }
        let mut raw = vec![];
        for b in self.blocks_of(&i)? {
            let v = self.block(b)?.clone();
            let mut o = 0;
            while o + 8 <= v.len() {
                let (n, len, nl) = (r32(&v, o), r16(&v, o + 4) as usize, v[o + 6] as usize);
                if len < 8 || o + len > v.len() {
                    break;
                }
                if n != 0 && nl <= len - 8 {
                    let name = String::from_utf8_lossy(&v[o + 8..o + 8 + nl]).to_string();
                    if name != "." && name != ".." {
                        raw.push((name, n));
                    }
                }
                o += len;
            }
        }
        let mut out = vec![];
        for (name, n) in raw {
            let x = self.inode(n)?;
            let m = r16(&x, 0) & 0xF000;
            out.push(Entry { name, ino: n, dir: m == DIR, link: m == LNK, size: Self::size_of(&x), mtime: r32(&x, 16) });
        }
        Ok(out)
    }
    pub fn lookup(&mut self, path: &str) -> Result<Option<u32>> {
        let mut ino = ROOT;
        for p in path.split('/').filter(|p| !p.is_empty()) {
            let i = self.inode(ino)?;
            if r16(&i, 0) & 0xF000 != DIR {
                return Ok(None);
            }
            match self.find_in(&i, p)? {
                Some(n) => ino = n,
                None => return Ok(None),
            }
        }
        Ok(Some(ino))
    }
    fn find_in(&mut self, dir: &[u8], name: &str) -> Result<Option<u32>> {
        for b in self.blocks_of(dir)? {
            let v = self.block(b)?;
            let mut o = 0;
            while o + 8 <= v.len() {
                let (n, len, nl) = (r32(v, o), r16(v, o + 4) as usize, v[o + 6] as usize);
                if len < 8 {
                    break;
                }
                if n != 0 && &v[o + 8..o + 8 + nl] == name.as_bytes() {
                    return Ok(Some(n));
                }
                o += len;
            }
        }
        Ok(None)
    }
    pub fn exists(&mut self, path: &str) -> bool {
        matches!(self.lookup(path), Ok(Some(_)))
    }
    pub fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let i = self.lookup(path)?.with_context(|| format!("{path} does not exist"))?;
        let mut l = self.read_dir_ino(i)?;
        l.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(l)
    }
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let ino = self.lookup(path)?.with_context(|| format!("{path} does not exist"))?;
        self.read_ino(ino)
    }
    pub fn read_ino(&mut self, ino: u32) -> Result<Vec<u8>> {
        let mut out = vec![];
        self.read_to(ino, &mut |b| {
            out.extend_from_slice(b);
            Ok(())
        })?;
        Ok(out)
    }
    /// Read a file piece by piece.
    pub fn read_to(&mut self, ino: u32, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let i = self.inode(ino)?;
        let size = Self::size_of(&i);
        if r16(&i, 0) & 0xF000 == LNK && size < 60 {
            return sink(&i[40..40 + size as usize]);
        }
        let blocks = self.blocks_of(&i)?;
        let mut left = size;
        let mut k = 0;
        while k < blocks.len() {
            let mut n = 1;
            while k + n < blocks.len() && n < 256 && (blocks[k] != 0 && blocks[k + n] == blocks[k] + n as u32 || blocks[k] == 0 && blocks[k + n] == 0) {
                n += 1;
            }
            let mut buf = vec![0u8; n * self.bs];
            if blocks[k] != 0 {
                let at = self.at(blocks[k]);
                self.dev.lock().unwrap().read_at(at, &mut buf)?;
                // a block that is still only in the cache (a folder)
                for q in 0..n {
                    if let Some((v, true)) = self.cache.get(&(blocks[k] + q as u32)) {
                        buf[q * self.bs..(q + 1) * self.bs].copy_from_slice(v);
                    }
                }
            }
            let t = left.min(buf.len() as u64) as usize;
            sink(&buf[..t])?;
            left -= t as u64;
            k += n;
        }
        Ok(())
    }

    fn add_entry(&mut self, dir: u32, name: &str, ino: u32, kind: u8) -> Result<()> {
        if name.is_empty() || name.len() > 255 || name.contains('/') {
            bail!("“{name}” cannot be a name on the card");
        }
        let need = (8 + name.len()).div_ceil(4) * 4;
        let mut di = self.inode(dir)?;
        let blocks = self.blocks_of(&di)?;
        let put = |v: &mut [u8], o: usize, len: usize| {
            w32(v, o, ino);
            w16(v, o + 4, len as u16);
            v[o + 6] = name.len() as u8;
            v[o + 7] = kind;
            v[o + 8..o + 8 + name.len()].copy_from_slice(name.as_bytes());
        };
        for b in &blocks {
            let v = self.block(*b)?;
            let mut o = 0;
            while o + 8 <= v.len() {
                let (n, len, nl) = (r32(v, o), r16(v, o + 4) as usize, v[o + 6] as usize);
                if len < 8 {
                    break;
                }
                let used = if n == 0 { 0 } else { (8 + nl).div_ceil(4) * 4 };
                if len - used >= need {
                    if used > 0 {
                        w16(v, o + 4, used as u16);
                    }
                    put(v, o + used, len - used);
                    self.dirty(*b);
                    return Ok(());
                }
                o += len;
            }
        }
        let b = self.alloc_block()?;
        self.fresh(b);
        let bs = self.bs;
        put(self.block(b)?, 0, bs);
        self.dirty(b);
        let mut all = blocks;
        all.push(b);
        // the table is written again as a whole: folders are small
        for lvl in 1..4u32 {
            let x = r32(&di, 40 + (11 + lvl as usize) * 4);
            self.free_indirect(x, lvl)?;
        }
        let extra = self.set_blocks(&mut di, &all)?;
        w32(&mut di, 4, (all.len() * bs) as u32);
        w32(&mut di, 28, (all.len() as u32 + extra) * (bs as u32 / 512));
        w32(&mut di, 16, now());
        self.put_inode(dir, &di)
    }
    fn del_entry(&mut self, dir: u32, name: &str) -> Result<()> {
        let di = self.inode(dir)?;
        for b in self.blocks_of(&di)? {
            let v = self.block(b)?;
            let (mut o, mut prev) = (0, None::<usize>);
            while o + 8 <= v.len() {
                let (n, len, nl) = (r32(v, o), r16(v, o + 4) as usize, v[o + 6] as usize);
                if len < 8 {
                    break;
                }
                if n != 0 && &v[o + 8..o + 8 + nl] == name.as_bytes() {
                    match prev {
                        Some(p) => {
                            let l = r16(v, p + 4) as usize + len;
                            w16(v, p + 4, l as u16)
                        }
                        None => w32(v, o, 0),
                    }
                    self.dirty(b);
                    return Ok(());
                }
                prev = Some(o);
                o += len;
            }
        }
        bail!("{name} not found")
    }

    fn split(path: &str) -> (&str, &str) {
        let p = path.trim_end_matches('/');
        match p.rfind('/') {
            Some(i) => (&p[..i], &p[i + 1..]),
            None => ("", p),
        }
    }
    fn can_write(&self) -> Result<()> {
        if self.read_only {
            bail!("this file system can only be read")
        }
        Ok(())
    }
    fn new_inode(&mut self, mode: u16, parent: u32) -> Result<(u32, Vec<u8>)> {
        let ino = self.alloc_inode(mode & 0xF000 == DIR, parent)?;
        let mut i = vec![0u8; 128];
        w16(&mut i, 0, mode);
        let t = now();
        for o in [8, 12, 16] {
            w32(&mut i, o, t);
        }
        w16(&mut i, 26, if mode & 0xF000 == DIR { 2 } else { 1 });
        Ok((ino, i))
    }
    /// Make a folder and everything above it.
    pub fn mkdir(&mut self, path: &str) -> Result<u32> {
        self.can_write()?;
        if let Some(i) = self.lookup(path)? {
            return Ok(i);
        }
        let (up, name) = Self::split(path);
        let parent = self.mkdir(up)?;
        let (ino, mut i) = self.new_inode(DIR | 0o755, parent)?;
        self.hint = self.gdo((ino - 1) / self.ipg, 8) + 1;
        let b = self.alloc_block()?;
        self.fresh(b);
        let bs = self.bs;
        let v = self.block(b)?;
        w32(v, 0, ino);
        w16(v, 4, 12);
        v[6] = 1;
        v[7] = 2;
        v[8] = b'.';
        w32(v, 12, parent);
        w16(v, 16, bs as u16 - 12);
        v[18] = 2;
        v[19] = 2;
        v[20] = b'.';
        v[21] = b'.';
        self.dirty(b);
        self.set_blocks(&mut i, &[b])?;
        w32(&mut i, 4, bs as u32);
        w32(&mut i, 28, bs as u32 / 512);
        self.put_inode(ino, &i)?;
        self.add_entry(parent, name, ino, 2)?;
        let mut p = self.inode(parent)?;
        let l = r16(&p, 26) + 1;
        w16(&mut p, 26, l);
        self.put_inode(parent, &p)?;
        Ok(ino)
    }
    /// The root folder and lost+found of a new file system.
    pub fn init_root(&mut self) -> Result<()> {
        let mut i = vec![0u8; 128];
        w16(&mut i, 0, DIR | 0o755);
        let t = now();
        for o in [8, 12, 16] {
            w32(&mut i, o, t);
        }
        w16(&mut i, 26, 2);
        let b = self.alloc_block()?;
        self.fresh(b);
        let bs = self.bs;
        let v = self.block(b)?;
        w32(v, 0, ROOT);
        w16(v, 4, 12);
        v[6] = 1;
        v[7] = 2;
        v[8] = b'.';
        w32(v, 12, ROOT);
        w16(v, 16, bs as u16 - 12);
        v[18] = 2;
        v[19] = 2;
        v[20..22].copy_from_slice(b"..");
        self.set_blocks(&mut i, &[b])?;
        w32(&mut i, 4, bs as u32);
        w32(&mut i, 28, bs as u32 / 512);
        self.put_inode(ROOT, &i)?;
        let o = 16;
        let v = r16(&self.gd, o) + 1;
        w16(&mut self.gd, o, v);
        self.mkdir("/lost+found")?;
        Ok(())
    }
    pub fn write(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let mut r = data;
        self.write_from(path, &mut r, data.len() as u64)
    }
    /// Write a file from something that can be read; folders above it are made.
    pub fn write_from(&mut self, path: &str, r: &mut dyn std::io::Read, size: u64) -> Result<()> {
        self.can_write()?;
        if size >= 2 << 30 {
            bail!("files of 2 GB and more do not fit on this file system");
        }
        if size + (4 << 20) > self.free() {
            bail!("not enough room on the card");
        }
        let (up, name) = Self::split(path);
        let parent = self.mkdir(up)?;
        let old = self.lookup(path)?;
        let (ino, mut i) = match old {
            Some(x) => {
                let mut i = self.inode(x)?;
                if r16(&i, 0) & 0xF000 == DIR {
                    bail!("{path} is a folder");
                }
                self.free_data(&mut i)?;
                let t = now();
                w32(&mut i, 12, t);
                w32(&mut i, 16, t);
                w16(&mut i, 0, REG | 0o644);
                (x, i)
            }
            None => self.new_inode(REG | 0o644, parent)?,
        };
        let n = size.div_ceil(self.bs as u64) as usize;
        let mut blocks = Vec::with_capacity(n);
        for _ in 0..n {
            blocks.push(self.alloc_block()?);
        }
        let mut k = 0;
        let mut left = size;
        while k < n {
            let mut c = 1;
            while k + c < n && c < 256 && blocks[k + c] == blocks[k] + c as u32 {
                c += 1;
            }
            let mut buf = vec![0u8; c * self.bs];
            let t = left.min(buf.len() as u64) as usize;
            r.read_exact(&mut buf[..t])?;
            left -= t as u64;
            let at = self.at(blocks[k]);
            self.dev.lock().unwrap().write_at(at, &buf)?;
            for q in 0..c {
                self.cache.remove(&(blocks[k] + q as u32));
            }
            k += c;
        }
        let extra = self.set_blocks(&mut i, &blocks)?;
        w32(&mut i, 4, size as u32);
        w32(&mut i, 28, (n as u32 + extra) * (self.bs as u32 / 512));
        self.put_inode(ino, &i)?;
        if old.is_none() {
            self.add_entry(parent, name, ino, 1)?;
        }
        Ok(())
    }
    #[allow(dead_code)]
    pub fn symlink(&mut self, path: &str, target: &str) -> Result<()> {
        self.can_write()?;
        if target.len() >= 60 {
            bail!("link too long");
        }
        let (up, name) = Self::split(path);
        let parent = self.mkdir(up)?;
        let (ino, mut i) = self.new_inode(LNK | 0o777, parent)?;
        i[40..40 + target.len()].copy_from_slice(target.as_bytes());
        w32(&mut i, 4, target.len() as u32);
        self.put_inode(ino, &i)?;
        self.add_entry(parent, name, ino, 7)
    }
    /// Delete a file or a folder with everything in it.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        self.can_write()?;
        let Some(ino) = self.lookup(path)? else { return Ok(()) };
        if ino == ROOT {
            bail!("not the whole card");
        }
        let mut i = self.inode(ino)?;
        let dir = r16(&i, 0) & 0xF000 == DIR;
        if dir {
            for e in self.read_dir_ino(ino)? {
                self.remove(&format!("{path}/{}", e.name))?;
            }
            i = self.inode(ino)?;
        }
        let (up, name) = Self::split(path);
        let parent = self.lookup(up)?.context("lost its folder")?;
        self.del_entry(parent, name)?;
        self.free_data(&mut i)?;
        w16(&mut i, 26, 0);
        w32(&mut i, 20, now());
        self.put_inode(ino, &i)?;
        let (g, k) = ((ino - 1) / self.ipg, (ino - 1) % self.ipg);
        let ib = self.gdo(g, 4);
        self.block(ib)?[(k / 8) as usize] &= !(1 << (k % 8));
        self.dirty(ib);
        let o = g as usize * self.gdsize + 14;
        let v = r16(&self.gd, o) + 1;
        w16(&mut self.gd, o, v);
        let f = r32(&self.sb, 16) + 1;
        w32(&mut self.sb, 16, f);
        if dir {
            let v = r16(&self.gd, o + 2) - 1;
            w16(&mut self.gd, o + 2, v);
            let mut p = self.inode(parent)?;
            let l = r16(&p, 26) - 1;
            w16(&mut p, 26, l);
            self.put_inode(parent, &p)?;
        }
        Ok(())
    }
    /// Rename or move. The new place must be free.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.can_write()?;
        if from == to {
            return Ok(());
        }
        if self.exists(to) {
            bail!("{to} already exists");
        }
        if to.starts_with(&format!("{from}/")) {
            bail!("a folder cannot go into itself");
        }
        let ino = self.lookup(from)?.with_context(|| format!("{from} does not exist"))?;
        let i = self.inode(ino)?;
        let m = r16(&i, 0) & 0xF000;
        let ((fu, fname), (tu, tn)) = (Self::split(from), Self::split(to));
        let np = self.mkdir(tu)?;
        let op = self.lookup(fu)?.context("lost its folder")?;
        self.add_entry(np, tn, ino, if m == DIR { 2 } else if m == LNK { 7 } else { 1 })?;
        self.del_entry(op, fname)?;
        if m == DIR && np != op {
            for (p, d) in [(op, -1i32), (np, 1)] {
                let mut x = self.inode(p)?;
                let l = (r16(&x, 26) as i32 + d) as u16;
                w16(&mut x, 26, l);
                self.put_inode(p, &x)?;
            }
            let b = self.blocks_of(&i)?[0];
            w32(self.block(b)?, 12, np); // ".."
            self.dirty(b);
        }
        Ok(())
    }
    /// The first block of a file and how many it has, when they lie in one piece.
    pub fn extent(&mut self, path: &str) -> Result<(u32, u32)> {
        let ino = self.lookup(path)?.context("no such file")?;
        let i = self.inode(ino)?;
        let b = self.blocks_of(&i)?;
        if b.is_empty() || b.iter().enumerate().any(|(k, x)| *x != b[0] + k as u32) {
            bail!("{path} is not in one piece");
        }
        Ok((b[0], b.len() as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Many random changes, each also made to a list in memory; in the end the
    /// files must be the same and e2fsck (where there is one) must be content.
    #[test]
    fn random_changes() {
        let p = std::env::temp_dir().join(format!("gxd-ext2-{}.img", std::process::id()));
        std::fs::File::create(&p).unwrap().set_len(600 << 20).unwrap();
        let dev = crate::dev::open_image(&p, true).unwrap();
        format(&dev, 1 << 20, 599 << 20, "test", |_| {}).unwrap();
        let mut fs = Fs::open(&dev, 1 << 20).unwrap();
        fs.init_root().ok();
        let mut all: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut s = 12345u64;
        let mut rnd = move |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        for i in 0..1500u64 {
            let dir = format!("/d{}/Ordner mit einem längeren Namen {}", rnd(5), rnd(4));
            let name = format!("{dir}/{}{}.epub", "x".repeat(rnd(150) as usize), rnd(40));
            match rnd(10) {
                0..=5 => {
                    let n = match rnd(20) {
                        0 => 9_000_000 + rnd(9_000_000),
                        1..=4 => rnd(400_000),
                        _ => rnd(9000),
                    };
                    let data: Vec<u8> = (0..n).map(|k| ((k * 31 + i) >> 3) as u8).collect();
                    fs.write(&name, &data).unwrap();
                    all.insert(name, data);
                }
                6 | 7 => {
                    if let Some(k) = all.keys().nth(rnd(all.len().max(1) as u64) as usize).cloned() {
                        fs.remove(&k).unwrap();
                        all.remove(&k);
                    }
                }
                8 => {
                    if let Some(k) = all.keys().nth(rnd(all.len().max(1) as u64) as usize).cloned() {
                        if !all.contains_key(&name) {
                            fs.rename(&k, &name).unwrap();
                            let v = all.remove(&k).unwrap();
                            all.insert(name, v);
                        }
                    }
                }
                _ => {
                    if rnd(12) == 0 {
                        fs.remove(&dir).unwrap();
                        all.retain(|k, _| !k.starts_with(&format!("{dir}/")));
                    }
                }
            }
            if rnd(200) == 0 {
                fs.sync().unwrap();
                fs = Fs::open(&dev, 1 << 20).unwrap();
            }
        }
        fs.sync().unwrap();
        let mut fs = Fs::open(&dev, 1 << 20).unwrap();
        for (k, v) in &all {
            assert!(fs.read(k).unwrap() == *v, "{k} differs");
        }
        fn count(fs: &mut Fs, p: &str) -> usize {
            fs.list(p).unwrap().iter().map(|e| if e.dir { if e.name == "lost+found" { 0 } else { count(fs, &format!("{p}/{}", e.name)) } } else { 1 }).sum()
        }
        assert_eq!(count(&mut fs, ""), all.len());
        drop(fs);
        drop(dev);
        let bare = p.with_extension("ext2");
        let b = std::fs::read(&p).unwrap();
        std::fs::write(&bare, &b[1 << 20..]).unwrap();
        if let Ok(o) = std::process::Command::new("e2fsck").arg("-fn").arg(&bare).output() {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        }
        std::fs::remove_file(p).ok();
        std::fs::remove_file(bare).ok();
    }
}
