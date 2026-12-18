//! Tidy book files: names the reader's library understands best, made from
//! the books' own metadata (EPUB) or their present names.
//!
//!   one book         Title - Author (Year).epub
//!   part of a series Series/NN - Title - Author (Year).epub   (1.5 stays 1.5)
//!
//! Titles and names in any script stay as they are; only characters no file
//! system allows are taken out. A file whose name already says the same is
//! left alone, and nothing is ever deleted: only renamed and moved.

use anyhow::Result;
use std::io::{Cursor, Read};

#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub title: String,
    pub author: String,
    pub year: String,
    pub series: String,
    pub index: String,
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

/// Text of the first element whose name ends with `tag` (dc:title, title, opf:title...).
fn element(xml: &str, tag: &str) -> Option<String> {
    let mut at = 0;
    while let Some(i) = xml[at..].find('<') {
        let s = at + i + 1;
        let end = xml[s..].find('>').map(|e| s + e)?;
        let head = &xml[s..end];
        let name = head.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        if !head.starts_with('/') && (name == tag || name.ends_with(&format!(":{tag}"))) && !head.ends_with('/') {
            let close = xml[end + 1..].find("</").map(|c| end + 1 + c)?;
            let v = unescape(xml[end + 1..close].trim());
            if !v.is_empty() {
                return Some(v);
            }
        }
        at = end;
    }
    None
}

/// `content` of <meta name="key" content="..."/> (calibre's series).
fn meta_content(xml: &str, key: &str) -> Option<String> {
    let pat = format!("name=\"{key}\"");
    let i = xml.find(&pat)?;
    let start = xml[..i].rfind('<')?;
    let end = i + xml[i..].find('>')?;
    let tag = &xml[start..end];
    let c = tag.find("content=\"")? + 9;
    let e = tag[c..].find('"')?;
    Some(unescape(&tag[c..c + e]))
}

/// EPUB 3: <meta property="belongs-to-collection" id="x">Series</meta> and its group-position.
fn collection(xml: &str) -> Option<(String, String)> {
    let i = xml.find("property=\"belongs-to-collection\"")?;
    let tag_end = i + xml[i..].find('>')?;
    let close = tag_end + xml[tag_end..].find("</")?;
    let name = unescape(xml[tag_end + 1..close].trim());
    let id = xml[xml[..i].rfind('<')?..tag_end].split("id=\"").nth(1).and_then(|x| x.split('"').next()).unwrap_or("").to_string();
    let mut pos = String::new();
    if !id.is_empty() {
        let refines = format!("refines=\"#{id}\"");
        let mut at = 0;
        while let Some(j) = xml[at..].find(&refines) {
            let k = at + j;
            let te = k + xml[k..].find('>').unwrap_or(0);
            let tag = &xml[xml[..k].rfind('<').unwrap_or(k)..te];
            if tag.contains("group-position") {
                if let Some(c) = xml[te..].find("</") {
                    pos = xml[te + 1..te + c].trim().to_string();
                }
                break;
            }
            at = te;
        }
    }
    if name.is_empty() { None } else { Some((name, pos)) }
}

pub fn epub_meta(bytes: &[u8]) -> Option<Meta> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    let mut container = String::new();
    z.by_name("META-INF/container.xml").ok()?.read_to_string(&mut container).ok()?;
    let p = container.find("full-path=\"")? + 11;
    let opf_path = container[p..].split('"').next()?.to_string();
    let mut opf = String::new();
    z.by_name(&opf_path).ok()?.read_to_string(&mut opf).ok()?;
    let mut m = Meta {
        title: element(&opf, "title").unwrap_or_default(),
        author: element(&opf, "creator").unwrap_or_default(),
        year: element(&opf, "date").map(|d| d.chars().take(4).collect::<String>()).filter(|y| y.len() == 4 && y.chars().all(|c| c.is_ascii_digit())).unwrap_or_default(),
        ..Default::default()
    };
    if let Some(s) = meta_content(&opf, "calibre:series") {
        m.series = s;
        m.index = meta_content(&opf, "calibre:series_index").unwrap_or_default();
    } else if let Some((s, i)) = collection(&opf) {
        m.series = s;
        m.index = i;
    }
    Some(m)
}

/// "Tolstoy, Leo" -> "Leo Tolstoy"; several authors: the first two.
fn author_name(a: &str) -> String {
    let parts: Vec<String> = a
        .split(['&', ';'])
        .map(|x| x.trim())
        .filter(|x| !x.is_empty())
        .take(2)
        .map(|x| match x.split_once(", ") {
            Some((last, first)) if !first.contains(',') && !last.contains(' ') => format!("{first} {last}"),
            _ => x.to_string(),
        })
        .collect();
    parts.join(" & ")
}

/// Out with what no file system allows; at most `max` bytes, on a character boundary.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => if c == ':' { ' ' } else { '-' },
            c if c.is_control() => ' ',
            c => c,
        };
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    let mut t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    while t.ends_with('.') || t.ends_with(' ') {
        t.pop();
    }
    t
}

fn number(index: &str) -> Option<String> {
    let v: f64 = index.trim().parse().ok()?;
    if v < 0.0 || v > 9999.0 {
        return None;
    }
    // 1 -> "01", 1.5 -> "1.5" (the library's own way: in-between books keep their plain number)
    if v.fract() == 0.0 { Some(format!("{:02}", v as i64)) } else { Some(format!("{}.{}", v.trunc() as i64, ((v.fract() * 10.0).round() as i64).min(9))) }
}

/// The name a book should have (relative to the Books folder).
pub fn proposed(m: &Meta, ext: &str) -> Option<String> {
    if m.title.trim().is_empty() {
        return None;
    }
    let mut name = clean(&m.title, 120);
    let a = author_name(&m.author);
    if !a.is_empty() {
        name = format!("{name} - {}", clean(&a, 60));
    }
    if !m.year.is_empty() {
        name = format!("{name} ({})", m.year);
    }
    let file = format!("{name}.{ext}");
    if !m.series.trim().is_empty() {
        if let Some(n) = number(&m.index) {
            return Some(format!("{}/{n} - {file}", clean(&m.series, 80)));
        }
    }
    Some(file)
}

#[derive(Clone, Debug)]
pub struct Move {
    pub from: String,
    pub to: String,
    pub take: bool,
}

/// What to rename in a folder of books. `read` gives a file's bytes (EPUB only
/// are read); `rel` are paths relative to the folder.
pub fn plan(files: &[String], read: &mut dyn FnMut(&str) -> Result<Vec<u8>>) -> Vec<Move> {
    let mut out = vec![];
    let mut taken: std::collections::HashSet<String> = files.iter().map(|f| f.to_lowercase()).collect();
    for rel in files {
        let ext = rel.rsplit('.').next().unwrap_or("").to_lowercase();
        if ext != "epub" && ext != "kepub" {
            continue;
        }
        let Ok(bytes) = read(rel) else { continue };
        let Some(m) = epub_meta(&bytes) else { continue };
        let Some(to) = proposed(&m, if rel.to_lowercase().ends_with(".kepub.epub") { "kepub.epub" } else { &ext }) else { continue };
        if to.eq_ignore_ascii_case(rel) {
            continue;
        }
        // a file already named in the library's own way (by the user) stays
        let base = rel.rsplit('/').next().unwrap_or(rel);
        let looks_curated = base.contains(" - ") && (base.contains(" (") || rel.contains('/'));
        let mut dest = to.clone();
        let mut k = 2;
        while taken.contains(&dest.to_lowercase()) {
            let (stem, e) = to.rsplit_once('.').unwrap_or((&to, ""));
            dest = format!("{stem} ({k}).{e}");
            k += 1;
        }
        taken.insert(dest.to_lowercase());
        out.push(Move { from: rel.clone(), to: dest, take: !looks_curated });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        let m = Meta { title: "Война и мир".into(), author: "Толстой, Лев".into(), year: "1869".into(), ..Default::default() };
        assert_eq!(proposed(&m, "epub").unwrap(), "Война и мир - Лев Толстой (1869).epub");
        let m = Meta { title: "Mistborn: The Final Empire".into(), author: "Brandon Sanderson".into(), year: "2006".into(), series: "Mistborn".into(), index: "1".into() };
        assert_eq!(proposed(&m, "epub").unwrap(), "Mistborn/01 - Mistborn  The Final Empire - Brandon Sanderson (2006).epub".replace("  ", " "));
        let m = Meta { title: "Edgedancer".into(), author: "Brandon Sanderson".into(), series: "The Stormlight Archive".into(), index: "2.5".into(), ..Default::default() };
        assert_eq!(proposed(&m, "epub").unwrap(), "The Stormlight Archive/2.5 - Edgedancer - Brandon Sanderson.epub");
        assert_eq!(clean("a/b: c?", 50), "a-b c-");
        let x = "<package><metadata><dc:title>百年孤独</dc:title><dc:creator opf:role=\"aut\">加西亚·马尔克斯</dc:creator><dc:date>1967-05-30</dc:date><meta name=\"calibre:series\" content=\"X &amp; Y\"/></metadata></package>";
        assert_eq!(element(x, "title").unwrap(), "百年孤独");
        assert_eq!(element(x, "creator").unwrap(), "加西亚·马尔克斯");
        assert_eq!(meta_content(x, "calibre:series").unwrap(), "X & Y");
    }
}
