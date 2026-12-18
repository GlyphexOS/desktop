//! Encrypted homes (gocryptfs format, GlyphexOS docs/encryption.md): opened with
//! the PIN, the password or the recovery key, and read. Nothing is changed.

use crate::ext2::Entry;
use crate::store::Files;
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes256;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::AesGcm;
use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine};

type Gcm = AesGcm<Aes256, aes::cipher::consts::U16>;

pub struct Vault {
    pub root: String,
    gcm: Gcm,
    names: [u8; 32],
}

fn b64(url: bool) -> GeneralPurpose {
    let c = GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    GeneralPurpose::new(if url { &alphabet::URL_SAFE } else { &alphabet::STANDARD }, c)
}
fn hk(key: &[u8], info: &str) -> [u8; 32] {
    let mut o = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(None, key).expand(info.as_bytes(), &mut o).unwrap();
    o
}
fn xor(a: &mut [u8; 16], b: &[u8]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= y
    }
}
fn mul2(b: &[u8; 16]) -> [u8; 16] {
    let mut o = [0u8; 16];
    let mut c = 0;
    for j in 0..16 {
        o[j] = b[j] << 1 | c;
        c = b[j] >> 7;
    }
    if c == 1 {
        o[0] ^= 135
    }
    o
}
/// EME (Halevi-Rogaway), decrypting.
fn eme_open(key: &[u8; 32], tweak: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 || data.len() > 2048 {
        bail!("bad name");
    }
    let aes = Aes256::new(&Array::from(*key));
    let enc = |b: &[u8; 16]| -> [u8; 16] {
        let mut x = Array::from(*b);
        aes.encrypt_block(&mut x);
        x.into()
    };
    let dec = |b: &[u8; 16]| -> [u8; 16] {
        let mut x = Array::from(*b);
        aes.decrypt_block(&mut x);
        x.into()
    };
    let m = data.len() / 16;
    let mut l = vec![];
    let mut li = enc(&[0u8; 16]);
    for _ in 0..m {
        li = mul2(&li);
        l.push(li);
    }
    let mut c: Vec<[u8; 16]> = (0..m)
        .map(|j| {
            let mut x: [u8; 16] = data[j * 16..j * 16 + 16].try_into().unwrap();
            xor(&mut x, &l[j]);
            dec(&x)
        })
        .collect();
    let mut mp = c[0];
    xor(&mut mp, tweak);
    for j in 1..m {
        let t = c[j];
        xor(&mut mp, &t);
    }
    let mc = dec(&mp);
    let mut mm = mp;
    xor(&mut mm, &mc);
    for j in 1..m {
        mm = mul2(&mm);
        xor(&mut c[j], &mm);
    }
    let mut c1 = mc;
    xor(&mut c1, tweak);
    for j in 1..m {
        let t = c[j];
        xor(&mut c1, &t);
    }
    c[0] = c1;
    let mut out = vec![];
    for j in 0..m {
        let mut x = dec(&c[j]);
        xor(&mut x, &l[j]);
        out.extend_from_slice(&x);
    }
    Ok(out)
}

impl Vault {
    /// `secret`: the PIN or password, or 64 hex digits of the recovery key.
    pub fn open(fs: &mut dyn Files, root: &str, secret: &str) -> Result<Vault> {
        let conf: serde_json::Value = serde_json::from_slice(&fs.read(&format!("{root}/gocryptfs.conf"))?)?;
        let flags: Vec<&str> = conf["FeatureFlags"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        for f in ["GCMIV128", "DirIV", "EMENames", "HKDF", "Raw64"] {
            if !flags.contains(&f) {
                bail!("this folder is encrypted in a way this program does not know ({f})");
            }
        }
        let hex: String = secret.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        let key = if hex.len() == 64 && secret.chars().all(|c| c.is_ascii_hexdigit() || c == '-' || c == ' ') {
            (0..32).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect::<Vec<u8>>()
        } else {
            let s = &conf["ScryptObject"];
            let n = s["N"].as_u64().context("damaged settings")?;
            let p = scrypt::Params::new(n.ilog2() as u8, s["R"].as_u64().unwrap_or(8) as u32, s["P"].as_u64().unwrap_or(1) as u32).map_err(|_| anyhow::anyhow!("damaged settings"))?;
            let salt = b64(false).decode(s["Salt"].as_str().unwrap_or(""))?;
            let mut kek = [0u8; 32];
            scrypt::scrypt(secret.as_bytes(), &salt, &p, &mut kek).map_err(|_| anyhow::anyhow!("damaged settings"))?;
            let ek = b64(false).decode(conf["EncryptedKey"].as_str().unwrap_or(""))?;
            let g = Gcm::new(&Array::from(hk(&kek, "AES-GCM file content encryption")));
            let iv: [u8; 16] = ek.get(..16).context("damaged settings")?.try_into()?;
            g.decrypt(&Array::from(iv), Payload { msg: &ek[16..], aad: &0u64.to_be_bytes() }).map_err(|_| anyhow::anyhow!("Wrong PIN, password or recovery key."))?
        };
        let v = Vault { root: root.to_string(), gcm: Gcm::new(&Array::from(hk(&key, "AES-GCM file content encryption"))), names: hk(&key, "EME filename encryption") };
        // a wrong recovery key shows itself here
        v.list(fs, root).context("Wrong recovery key.")?;
        Ok(v)
    }
    fn name(&self, fs: &mut dyn Files, dir: &str, iv: &[u8], c: &str) -> Result<String> {
        let mut c = c.to_string();
        if c.starts_with("gocryptfs.longname.") {
            c = String::from_utf8(fs.read(&format!("{dir}/{c}.name"))?)?.trim().to_string();
        }
        let p = eme_open(&self.names, iv, &b64(true).decode(&c)?)?;
        let n = *p.last().unwrap() as usize;
        if n == 0 || n > 16 || p[p.len() - n..].iter().any(|x| *x as usize != n) {
            bail!("wrong key");
        }
        Ok(String::from_utf8(p[..p.len() - n].to_vec())?)
    }
    /// What is in a folder (given by its encrypted path): real name, and the entry on the card.
    pub fn list(&self, fs: &mut dyn Files, dir: &str) -> Result<Vec<(String, Entry)>> {
        let iv = fs.read(&format!("{dir}/gocryptfs.diriv"))?;
        let mut out = vec![];
        for e in fs.list(dir)? {
            if e.name == "gocryptfs.conf" || e.name == "gocryptfs.diriv" || (e.name.starts_with("gocryptfs.longname.") && e.name.ends_with(".name")) {
                continue;
            }
            out.push((self.name(fs, dir, &iv, &e.name)?, e));
        }
        out.sort_by(|a, b| b.1.dir.cmp(&a.1.dir).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        Ok(out)
    }
    /// Read a file; the pieces go to `sink` in order.
    pub fn read_to(&self, fs: &mut dyn Files, ino: u32, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut head: Option<[u8; 16]> = None;
        let mut buf: Vec<u8> = vec![];
        let mut n = 0u64;
        const B: usize = 4096 + 32;
        let open = |chunk: &[u8], id: &[u8; 16], n: u64, sink: &mut dyn FnMut(&[u8]) -> Result<()>| -> Result<()> {
            if chunk.iter().all(|b| *b == 0) {
                return sink(&vec![0u8; chunk.len().saturating_sub(32)]);
            }
            let iv: [u8; 16] = chunk.get(..16).context("damaged file")?.try_into()?;
            let mut aad = n.to_be_bytes().to_vec();
            aad.extend_from_slice(id);
            sink(&self.gcm.decrypt(&Array::from(iv), Payload { msg: &chunk[16..], aad: &aad }).map_err(|_| anyhow::anyhow!("a damaged block"))?)
        };
        fs.read_to(ino, &mut |d| {
            buf.extend_from_slice(d);
            if head.is_none() && buf.len() >= 18 {
                if buf[..2] != [0, 2] {
                    bail!("unknown file version");
                }
                head = Some(buf[2..18].try_into()?);
                buf.drain(..18);
            }
            if let Some(id) = head {
                let mut o = 0;
                while buf.len() - o >= B {
                    open(&buf[o..o + B], &id, n, sink)?;
                    n += 1;
                    o += B;
                }
                buf.drain(..o);
            }
            Ok(())
        })?;
        if let Some(id) = head {
            if !buf.is_empty() {
                open(&buf, &id, n, sink)?;
            }
        }
        Ok(())
    }
}
