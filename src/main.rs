#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! GlyphexOS Desktop: look after the SD card of a Kobo Clara HD that runs GlyphexOS.

mod card;
mod crypt;
mod dev;
mod ext2;
mod ftp;
mod organize;
mod store;
mod gui;
mod lua;

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const HELP: &str = "GlyphexOS Desktop

Without arguments: the window. For scripts and tests:
  glyphexos-desktop open    IMAGE                           the window with this image open
  glyphexos-desktop disks
  glyphexos-desktop info    CARD
  glyphexos-desktop backup  CARD FILE.zip
  glyphexos-desktop restore FILE.zip|FILE.img CARD
  glyphexos-desktop install CARD FILE.gxu [BACKUP.zip]      without a backup the card's own boot area is used
  glyphexos-desktop download FILE.gxu                       the newest GlyphexOS
  glyphexos-desktop repair  CARD FILE.gxu
  glyphexos-desktop ls|get|put|rm|mv|mkdir CARD PATH ...
  glyphexos-desktop set     ftp://[PASSWORD@]ADDRESS KEY VALUE   change a setting of the running reader
  glyphexos-desktop organize FOLDER [--apply]                     book names from their information
  glyphexos-desktop unlock  CARD USER SECRET [OUTPUT FOLDER]
CARD: a disk from the list, an image file, or the reader over Wi-Fi: ftp://[PASSWORD@]ADDRESS";

fn open(p: &str) -> Result<dev::Dev> {
    if let Some(d) = dev::list().into_iter().find(|d| d.path == p) {
        return dev::open(&d);
    }
    dev::open_image(Path::new(p), true)
}

/// ftp://[password@]address -> the reader over Wi-Fi
fn net(u: &str) -> Result<store::Net> {
    let rest = u.strip_prefix("ftp://").context("an address like ftp://192.168.1.177")?;
    let (pw, host) = rest.rsplit_once('@').map(|(p, h)| (p.to_string(), h)).unwrap_or((String::new(), rest));
    let host = host.trim_end_matches('/');
    Ok(store::Net::new(ftp::Ftp::connect(host, &pw)?, host))
}

fn cli(a: &[String]) -> Result<()> {
    let job = card::Job::default();
    let arg = |i: usize| a.get(i).map(|s| s.as_str()).context(HELP);
    match a[0].as_str() {
        "disks" => dev::list().iter().for_each(|d| println!("{}  {}  {}", d.path, card::gb(d.size), d.name)),
        "info" => println!("{:#?}", card::identify(&open(arg(1)?)?)?),
        "backup" => card::backup(&open(arg(1)?)?, Path::new(arg(2)?), &job)?,
        "restore" => card::restore(Path::new(arg(1)?), &open(arg(2)?)?, &job)?,
        "install" => {
            let d = open(arg(1)?)?;
            let parts = match a.get(3) {
                Some(b) => card::parts_of_backup(Path::new(b))?,
                None => card::parts_of_card(&d)?,
            };
            println!("GlyphexOS {} installed", card::install(&d, &parts, Path::new(arg(2)?), &job)?);
        }
        "download" => {
            let r = card::latest()?;
            card::download(&r, Path::new(arg(1)?), &job)?;
            println!("GlyphexOS {}", r.version);
        }
        "repair" => println!("GlyphexOS {}", card::repair(&open(arg(1)?)?, Path::new(arg(2)?), &job)?),
        "unlock" => {
            let mut fs = card::open_fs(&open(arg(1)?)?)?;
            let v = crypt::Vault::open(&mut fs, &format!("/home/{}.crypt", arg(2)?), arg(3)?)?;
            let out = a.get(4).map(PathBuf::from);
            fn walk(fs: &mut ext2::Fs, v: &crypt::Vault, dir: &str, rel: &str, out: &Option<PathBuf>) -> Result<()> {
                for (n, e) in v.list(fs, dir)? {
                    println!("{rel}{n}");
                    if e.dir {
                        walk(fs, v, &format!("{dir}/{}", e.name), &format!("{rel}{n}/"), out)?;
                    } else if let Some(o) = out {
                        let p = o.join(rel);
                        std::fs::create_dir_all(&p)?;
                        let mut f = std::fs::File::create(p.join(&n))?;
                        v.read_to(fs, e.ino, &mut |b| Ok(std::io::Write::write_all(&mut f, b)?))?;
                    }
                }
                Ok(())
            }
            let root = v.root.clone();
            walk(&mut fs, &v, &root, "", &out)?;
        }
        "set" => {
            let mut n = net(arg(1)?)?;
            n.ftp.set(arg(2)?, a.get(3).map(|s| s.as_str()).unwrap_or(""))?;
            println!("{} changed", arg(2)?);
        }
        "organize" => {
            let root = PathBuf::from(arg(1)?);
            fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
                for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    let r = if rel.is_empty() { n.clone() } else { format!("{rel}/{n}") };
                    if e.path().is_dir() { walk(&e.path(), &r, out) } else { out.push(r) }
                }
            }
            let mut files = vec![];
            walk(&root, "", &mut files);
            let moves = organize::plan(&files, &mut |r| Ok(std::fs::read(root.join(r))?));
            let apply = a.iter().any(|x| x == "--apply");
            for m in moves.iter().filter(|m| m.take) {
                println!("{}  ->  {}", m.from, m.to);
                if apply {
                    let to = root.join(&m.to);
                    if let Some(d) = to.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    if !to.exists() {
                        std::fs::rename(root.join(&m.from), to)?;
                    }
                }
            }
        }
        c @ ("ls" | "get" | "put" | "rm" | "mv" | "mkdir") => {
            use store::Files;
            let mut fs: store::Store = if arg(1)?.starts_with("ftp://") { store::Store::Net(net(arg(1)?)?) } else { store::Store::Card(card::open_fs(&open(arg(1)?)?)?) };
            let p = arg(2)?;
            match c {
                "ls" => fs.list(p)?.iter().for_each(|e| println!("{}{}  {}", e.name, if e.dir { "/" } else { "" }, e.size)),
                "get" => std::fs::write(arg(3)?, fs.read(p)?)?,
                "put" => {
                    let mut f = std::fs::File::open(arg(3)?)?;
                    let n = f.metadata()?.len();
                    fs.write_from(p, &mut f, n)?
                }
                "rm" => fs.remove(p)?,
                "mv" => fs.rename(p, arg(3)?)?,
                _ => {
                    fs.mkdir(p)?;
                }
            }
            fs.sync()?;
        }
        _ => println!("{HELP}"),
    }
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a.first().is_some_and(|x| x == "--helper") && a.len() == 4 {
        if let Err(e) = dev::helper(&a[1], &a[2], &a[3]) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    let window = a.first().is_some_and(|x| x == "open");
    if !a.is_empty() && !window {
        if let Err(e) = cli(&a) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = gui::run(a.get(1).map(PathBuf::from), a.get(2).and_then(|x| x.parse().ok())) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
