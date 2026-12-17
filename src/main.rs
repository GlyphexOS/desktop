#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! GlyphexOS Desktop: look after the SD card of a Kobo Clara HD that runs GlyphexOS.

mod card;
mod crypt;
mod dev;
mod ext2;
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
  glyphexos-desktop unlock  CARD USER SECRET [OUTPUT FOLDER]
CARD: a disk from the list, or an image file.";

fn open(p: &str) -> Result<dev::Dev> {
    if let Some(d) = dev::list().into_iter().find(|d| d.path == p) {
        return dev::open(&d);
    }
    dev::open_image(Path::new(p), true)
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
        c @ ("ls" | "get" | "put" | "rm" | "mv" | "mkdir") => {
            let mut fs = card::open_fs(&open(arg(1)?)?)?;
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
