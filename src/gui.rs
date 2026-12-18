//! The window.

use crate::card::{self, gb, Info, Job, Kind};
use crate::crypt::Vault;
use crate::dev::{self, Dev, Disk};
use crate::ext2::Entry;
use crate::store::{Files, Net, Store};
use crate::lua::{self, Val};
use anyhow::{Context, Result};
use eframe::egui::{self, Align, Color32, Layout, RichText};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Card,
    Backup,
    Install,
    Books,
    Files,
    Settings,
    Locked,
    Repair,
    About,
}
const PAGES: [(Page, &str); 9] = [
    (Page::Card, "Card"),
    (Page::Backup, "Back up and restore"),
    (Page::Install, "Install or update"),
    (Page::Books, "Books"),
    (Page::Files, "All files"),
    (Page::Settings, "Settings"),
    (Page::Locked, "Encrypted homes"),
    (Page::Repair, "Repair and logs"),
    (Page::About, "About"),
];

type Shared = Arc<Mutex<Store>>;
type Done = Box<dyn FnOnce(&mut App) + Send>;
struct Task {
    job: Job,
    rx: Receiver<Result<Done>>,
    title: String,
}
enum Ask {
    /// a question with yes or no
    Yes { title: String, text: String, ok: String, danger: bool, then: Box<dyn FnOnce(&mut App)> },
    /// a line of text
    Line { title: String, value: String, then: Box<dyn FnOnce(&mut App, String)> },
}

#[derive(Default)]
struct Browser {
    path: String,
    list: Vec<Entry>,
    picked: BTreeSet<String>,
    stale: bool,
}

struct Library {
    val: Val,
    path: String,
    current: Option<usize>,
}

pub struct App {
    page: Page,
    disks: Vec<Disk>,
    disk: Option<usize>,
    card: Option<(String, Dev, Info)>,
    fs: Option<Shared>,
    task: Option<Task>,
    ask: Option<Ask>,
    message: Option<(String, bool)>,
    user: String,
    users: Vec<String>,
    books: Browser,
    files: Browser,
    library: Option<Library>,
    conf: String,
    conf_dirty: bool,
    managers: Vec<(String, String, String)>,
    backup: Option<(PathBuf, card::BackupInfo)>,
    gxu: Option<PathBuf>,
    release: Option<card::Release>,
    vault: Option<Vault>,
    vault_user: String,
    secret: String,
    vault_dir: Vec<(String, String)>,
    vault_list: Vec<(String, Entry)>,
    log: (String, String),
    filter: String,
    /// the reader over Wi-Fi: address, password, remember it
    net: crate::store::Saved,
    /// the settings file as it was read, to send only what changed over Wi-Fi
    conf_orig: String,
    /// book files to rename (Books > Organize): where, and what
    organize: Option<Organize>,
}

enum OrgRoot {
    Reader(String),
    Computer(PathBuf),
}
struct Organize {
    root: OrgRoot,
    moves: Vec<crate::organize::Move>,
}

/// `image`: an image file to open at once; `page`: the page to show.
pub fn run(image: Option<PathBuf>, page: Option<usize>) -> eframe::Result<()> {
    let opt = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([1060.0, 720.0]).with_min_inner_size([820.0, 560.0]).with_icon(icon()), ..Default::default() };
    eframe::run_native("GlyphexOS Desktop", opt, Box::new(|cc| {
        fonts(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = egui::vec2(10.0, 9.0);
            s.spacing.button_padding = egui::vec2(14.0, 7.0);
            for (t, f) in s.text_styles.iter_mut() {
                f.size = match t {
                    egui::TextStyle::Heading => 25.0,
                    egui::TextStyle::Small => 12.5,
                    _ => 15.0,
                }
            }
        });
        let mut a = App::new();
        if let Some(p) = image {
            let d = dev::open_image(&p, true)?;
            let i = card::identify(&d)?;
            a.opened(p.file_name().unwrap_or_default().to_string_lossy().to_string(), d, i);
        }
        if let Some(p) = page.and_then(|n| PAGES.get(n)) {
            a.page = p.0
        }
        Ok(Box::new(a))
    }))
}

/// Titles of books come in every script: the fonts of the computer help where the built-in one ends.
fn fonts(ctx: &egui::Context) {
    let mut list: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        let w = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("Fonts");
        list.extend(["segoeui.ttf", "YuGothM.ttc", "msgothic.ttc", "msyh.ttc", "malgun.ttf", "Nirmala.ttc", "Nirmala.ttf", "LeelawUI.ttf"].iter().map(|f| w.join(f)));
    } else if cfg!(target_os = "macos") {
        list.extend(["/System/Library/Fonts/Supplemental/Arial Unicode.ttf", "/Library/Fonts/Arial Unicode.ttf", "/System/Library/Fonts/Hiragino Sans GB.ttc", "/System/Library/Fonts/AppleSDGothicNeo.ttc"].iter().map(PathBuf::from));
    } else {
        for l in ["el", "he", "ar", "fa", "hi", "th", "ja", "ko", "zh-cn"] {
            if let Ok(o) = std::process::Command::new("fc-match").args(["-f", "%{file}", &format!("sans:lang={l}")]).output() {
                list.push(PathBuf::from(String::from_utf8_lossy(&o.stdout).trim().to_string()))
            }
        }
    }
    let mut d = egui::FontDefinitions::default();
    let mut seen = BTreeSet::new();
    for p in list {
        let n = p.display().to_string();
        if !seen.insert(n.clone()) {
            continue;
        }
        if let Ok(b) = std::fs::read(&p) {
            d.font_data.insert(n.clone(), Arc::new(egui::FontData::from_owned(b)));
            for f in d.families.values_mut() {
                f.push(n.clone())
            }
        }
    }
    ctx.set_fonts(d);
}

/// A page with a corner folded over, like the mark of the system.
fn icon() -> egui::IconData {
    let n = 64usize;
    let mut v = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let inside = (10..54).contains(&x) && (4..60).contains(&y) && x + 16 > y.saturating_sub(0).min(0) && !(x > 40 && y < 18 && x - 40 > y.saturating_sub(4));
            let line = inside && (y == 26 || y == 27 || y == 35 || y == 36 || y == 44 || y == 45) && (18..46).contains(&x);
            let c = if !inside { [0, 0, 0, 0] } else if line { [255, 255, 255, 255] } else { [24, 24, 24, 255] };
            v[(y * n + x) * 4..(y * n + x) * 4 + 4].copy_from_slice(&c);
        }
    }
    egui::IconData { rgba: v, width: n as u32, height: n as u32 }
}

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME").or(std::env::var_os("LOCALAPPDATA")).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"))).unwrap_or(std::env::temp_dir());
    let d = base.join("glyphexos-desktop");
    std::fs::create_dir_all(&d).ok();
    d
}
fn join(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}
fn today() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64 / 86400).unwrap_or(0);
    let z = d + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{}-{:02}-{:02}", yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

impl App {
    fn new() -> App {
        App {
            page: Page::Card,
            disks: dev::list(),
            disk: None,
            card: None,
            fs: None,
            task: None,
            ask: None,
            message: None,
            user: "reader".into(),
            users: vec![],
            books: Browser::default(),
            files: Browser::default(),
            library: None,
            conf: String::new(),
            conf_dirty: false,
            managers: vec![],
            backup: None,
            gxu: None,
            release: None,
            vault: None,
            vault_user: String::new(),
            secret: String::new(),
            vault_dir: vec![],
            vault_list: vec![],
            log: Default::default(),
            filter: String::new(),
            net: crate::store::load_saved(),
            conf_orig: String::new(),
            organize: None,
        }
    }
    fn error(&mut self, e: impl std::fmt::Display) {
        self.message = Some((e.to_string(), false));
    }
    fn good(&mut self, t: impl Into<String>) {
        self.message = Some((t.into(), true));
    }
    /// "Done.", unless something of it failed.
    fn done(&mut self) {
        if self.message.is_none() {
            self.good("Done.")
        }
    }
    /// Run something long beside the window; what it returns runs here when it is done.
    fn start(&mut self, title: &str, f: impl FnOnce(&Job) -> Result<Done> + Send + 'static) {
        let (tx, rx) = channel();
        let job = Job::default();
        let j = job.clone();
        self.message = None;
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&j))).unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside the program")));
            tx.send(r).ok();
        });
        self.task = Some(Task { job, rx, title: title.into() });
    }
    fn with<T>(&mut self, f: impl FnOnce(&mut Store) -> Result<T>) -> Option<T> {
        let Some(fs) = self.fs.clone() else { return None };
        let r = f(&mut fs.lock().unwrap());
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.error(format!("{e:#}"));
                None
            }
        }
    }
    /// The same for something that changes the card: written at once.
    fn change<T>(&mut self, f: impl FnOnce(&mut Store) -> Result<T>) -> Option<T> {
        self.with(|fs| {
            let v = f(fs);
            fs.sync()?;
            v
        })
    }

    fn opened(&mut self, name: String, d: Dev, i: Info) {
        self.fs = None;
        self.users.clear();
        self.library = None;
        self.vault = None;
        self.vault_list.clear();
        if i.kind == Kind::Glyphex {
            match card::open_fs(&d) {
                Ok(fs) => {
                    self.fs = Some(Arc::new(Mutex::new(Store::Card(fs))));
                    self.load_card();
                }
                Err(e) => self.error(format!("{e:#}")),
            }
        }
        self.card = Some((name, d, i));
    }
    fn load_card(&mut self) {
        let home = self.with(|fs| fs.list("/home")).unwrap_or_default();
        self.users = home.iter().filter(|e| e.dir && !e.name.ends_with(".crypt") && !home.iter().any(|x| x.name == format!("{}.crypt", e.name))).map(|e| e.name.clone()).collect();
        if !self.users.contains(&self.user) {
            self.user = self.users.first().cloned().unwrap_or_default();
        }
        self.conf = self.with(|fs| fs.read("/etc/glyphex.conf")).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
        self.conf_orig = self.conf.clone();
        self.conf_dirty = false;
        self.set_user();
        self.files = Browser { path: "/".into(), stale: true, ..Default::default() };
    }
    fn set_user(&mut self) {
        self.books = Browser { path: format!("/home/{}/Books", self.user), stale: true, ..Default::default() };
        let p = format!("/home/{}/.config/org.glyphex.atrium/library.lua", self.user);
        self.library = None;
        if self.user.is_empty() {
            return;
        }
        let v = self.with(|fs| Ok(if fs.exists(&p) { Some(fs.read(&p)?) } else { None })).flatten();
        let val = v.and_then(|b| lua::parse(&String::from_utf8_lossy(&b)).ok()).unwrap_or(Val::Tab(vec![]));
        self.library = Some(Library { val, path: p, current: None });
        // home screens and reading apps that are installed
        let u = self.user.clone();
        self.managers = self
            .with(|fs| {
                let mut out = vec![];
                for d in ["/usr/share/glyphex/packages".to_string(), format!("/home/{u}/Homes"), format!("/home/{u}/Readers")] {
                    for e in fs.list(&d).unwrap_or_default() {
                        if e.name.ends_with(".gxa") {
                            let b = fs.read_ino(e.ino)?;
                            if let Some((id, name, ty)) = manifest(&b) {
                                if ty == "home" || ty == "reader" {
                                    out.push((id, name, ty))
                                }
                            }
                        }
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();
    }
    fn conf_get(&self, k: &str) -> String {
        self.conf.lines().filter(|l| !l.trim_start().starts_with('#')).find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|x| x.1.trim().to_string())).unwrap_or_default()
    }
    fn conf_set(&mut self, k: &str, v: &str) {
        let mut done = false;
        let mut out: Vec<String> = vec![];
        for l in self.conf.lines() {
            if !l.trim_start().starts_with('#') && l.split_once('=').is_some_and(|(a, _)| a.trim() == k) {
                if !done {
                    out.push(format!("{k} = {v}"));
                }
                done = true;
            } else {
                out.push(l.to_string())
            }
        }
        if !done {
            out.push(format!("{k} = {v}"))
        }
        self.conf = out.join("\n") + "\n";
        self.conf_dirty = true;
    }
    fn save_library(&mut self) {
        let Some(l) = &self.library else { return };
        let mut s = String::from("-- Atrium library: preferences, collections, favourites\nreturn ");
        l.val.write(0, &mut s);
        s.push('\n');
        let p = l.path.clone();
        self.change(|fs| fs.write(&p, s.as_bytes()));
    }

    // ------------------------------------------------------------ pages

    fn page_card(&mut self, ui: &mut egui::Ui) {
        title(ui, "Your card");
        ui.label("Take the microSD card out of the reader (switched off), put it into a card reader and choose it here.");
        ui.horizontal(|ui| {
            let text = self.disk.and_then(|i| self.disks.get(i)).map(|d| format!("{}   {}   {}", d.name, gb(d.size), d.path)).unwrap_or("No card chosen".into());
            egui::ComboBox::from_id_salt("disks").width(440.0).selected_text(text).show_ui(ui, |ui| {
                for (i, d) in self.disks.iter().enumerate() {
                    ui.selectable_value(&mut self.disk, Some(i), format!("{}   {}   {}", d.name, gb(d.size), d.path));
                }
                if self.disks.is_empty() {
                    ui.label("No card reader found");
                }
            });
            if ui.button("Look again").clicked() {
                self.disks = dev::list();
                self.disk = if self.disks.len() == 1 { Some(0) } else { None };
            }
            if ui.add_enabled(self.disk.is_some(), egui::Button::new(RichText::new("Open").strong())).clicked() {
                let d = self.disks[self.disk.unwrap()].clone();
                self.start("Opening the card", move |j| {
                    j.say("Your computer may ask for your password: writing to a whole card needs it");
                    let dev = dev::open(&d)?;
                    let i = card::identify(&dev)?;
                    Ok(Box::new(move |a: &mut App| a.opened(d.name, dev, i)))
                });
            }
            if ui.button("Open an image file…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Card image", &["img"]).pick_file() {
                    self.start("Opening the image", move |_| {
                        let dev = dev::open_image(&p, true)?;
                        let i = card::identify(&dev)?;
                        Ok(Box::new(move |a: &mut App| a.opened(p.file_name().unwrap_or_default().to_string_lossy().to_string(), dev, i)))
                    });
                }
            }
        });
        ui.add_space(12.0);
        self.wifi_box(ui);
        ui.add_space(12.0);
        let Some((name, _, i)) = &self.card else { return };
        let (name, i) = (name.clone(), i.clone());
        egui::Frame::group(ui.style()).inner_margin(18.0).show(ui, |ui| {
            ui.set_min_width(560.0);
            ui.label(RichText::new(match i.kind {
                Kind::Glyphex => format!("GlyphexOS {}", i.version),
                Kind::Stock => "The original Kobo software".into(),
                Kind::Other => "Not a card of a Kobo or GlyphexOS".into(),
            }).size(22.0).strong());
            ui.label(format!("{name}, {}", gb(i.size)));
            if i.kind == Kind::Glyphex {
                ui.label(format!("{} free of {}", gb(i.free), gb(i.fs_size)));
            }
            if i.kind != Kind::Other && !i.complete {
                ui.colored_label(RED, "The boot area of this card is damaged.");
            }
            ui.add_space(6.0);
            ui.label(match i.kind {
                Kind::Stock => "First make a backup: it is your way back, and GlyphexOS is installed with parts of it.",
                Kind::Glyphex => "You can look after books, settings and files, make a backup, or update it.",
                Kind::Other => "You can put a backup or GlyphexOS on it.",
            });
            ui.horizontal(|ui| {
                if i.kind == Kind::Stock && ui.button("Make a backup").clicked() {
                    self.page = Page::Backup
                }
                if i.kind == Kind::Glyphex && ui.button("Books").clicked() {
                    self.page = Page::Books
                }
                if ui.button("Install or update").clicked() {
                    self.page = Page::Install
                }
                if ui.button("Close the card").clicked() {
                    self.card = None;
                    self.fs = None;
                    self.good("You can take the card out now.");
                }
            });
        });
    }

    fn is_net(&self) -> bool {
        self.fs.as_ref().is_some_and(|f| matches!(*f.lock().unwrap(), Store::Net(_)))
    }

    /// The reader over Wi-Fi: no card reader needed for books, settings, files and logs.
    fn wifi_box(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).inner_margin(18.0).show(ui, |ui| {
            ui.set_min_width(560.0);
            ui.label(RichText::new("Or the reader itself, over Wi-Fi").size(18.0).strong());
            if self.is_net() {
                let (host, info) = {
                    let f = self.fs.clone().unwrap();
                    let mut g = f.lock().unwrap();
                    let n = g.net().unwrap();
                    (n.host.clone(), (n.ftp.info("version"), n.ftp.info("battery"), n.ftp.info("password") == "1", n.ftp.info("user")))
                };
                ui.label(format!("Connected to {host}: GlyphexOS {}, {}, battery {} %", info.0, if info.3.is_empty() { "reader".into() } else { info.3.clone() }, info.1));
                ui.label(RichText::new("Books, settings, all files and logs work as with the card. The settings are changed in the running system at once.").weak());
                if !info.2 {
                    ui.colored_label(RED, "The FTP server has no password: anybody in your network can reach the reader's files, and settings cannot be changed over Wi-Fi.");
                    ui.horizontal(|ui| {
                        ui.label("New password:");
                        ui.add(egui::TextEdit::singleline(&mut self.net.password).password(true).desired_width(200.0));
                        if ui.add_enabled(self.net.password.len() >= 4, egui::Button::new("Set it on the reader")).clicked() {
                            let pw = self.net.password.clone();
                            let f = self.fs.clone().unwrap();
                            let r = f.lock().unwrap().net().unwrap().ftp.set("ftp.password", &pw);
                            match r {
                                Ok(()) => {
                                    if let Some(n) = f.lock().unwrap().net() {
                                        n.ftp.info.retain(|(k, _)| k != "password");
                                        n.ftp.info.push(("password".into(), "1".into()));
                                    }
                                    crate::store::save_saved(&self.net);
                                    self.good("The reader has a password now. Keep it: you need it to connect.")
                                }
                                Err(e) => self.error(format!("{e:#}")),
                            }
                        }
                    });
                }
                if ui.button("Disconnect").clicked() {
                    self.fs = None;
                    self.users.clear();
                    self.library = None;
                    self.good("Disconnected.");
                }
                return;
            }
            ui.label("On the reader, Wi-Fi and the FTP server must be on. Settings > Wi-Fi & FTP shows its address.");
            egui::Grid::new("net").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Address");
                ui.add(egui::TextEdit::singleline(&mut self.net.host).hint_text("192.168.1.177").desired_width(240.0));
                ui.end_row();
                ui.label("Password");
                ui.add(egui::TextEdit::singleline(&mut self.net.password).password(true).hint_text("empty if it has none").desired_width(240.0));
                ui.end_row();
            });
            ui.checkbox(&mut self.net.remember, "Remember the password on this computer (only your user account can read it)");
            if ui.add_enabled(!self.net.host.trim().is_empty(), egui::Button::new(RichText::new("Connect").strong())).clicked() {
                let (host, pw) = (self.net.host.trim().to_string(), self.net.password.clone());
                crate::store::save_saved(&self.net);
                self.start("Connecting to the reader", move |j| {
                    j.say(&format!("Asking {host}"));
                    let f = crate::ftp::Ftp::connect(&host, &pw)?;
                    let net = Net::new(f, &host);
                    Ok(Box::new(move |a: &mut App| {
                        a.card = None;
                        a.fs = Some(Arc::new(Mutex::new(Store::Net(net))));
                        a.load_card();
                        a.good("Connected over Wi-Fi.");
                    }))
                });
            }
        });
    }

    fn page_backup(&mut self, ui: &mut egui::Ui) {
        title(ui, "Back up and restore");
        ui.label("A backup is one .zip with everything on the card, also the parts that only your reader has. Keep the one of your original card somewhere safe: with it you can always go back.");
        ui.add_space(8.0);
        let Some((_, d, i)) = &self.card else { return need_card(ui) };
        let (d, i) = (d.clone(), i.clone());
        if ui.add(big("Back up this card…")).clicked() {
            let n = match i.kind {
                Kind::Stock => "Kobo original",
                Kind::Glyphex => "GlyphexOS",
                Kind::Other => "Card",
            };
            if let Some(p) = rfd::FileDialog::new().set_file_name(format!("{n} backup {}.zip", today())).add_filter("Backup", &["zip"]).save_file() {
                let d = d.clone();
                self.start("Backing up", move |j| {
                    card::backup(&d, &p, j)?;
                    Ok(Box::new(move |a: &mut App| a.good(format!("The backup is in {}", p.display()))))
                });
            }
        }
        ui.label(RichText::new("Reading a card of 8 GB takes 5 to 15 minutes. The file can become nearly as big as the card, so have that much space free.").weak());
        if i.kind == Kind::Stock && ui.button("Copy only the books from it…").clicked() {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                let d = d.clone();
                self.start("Copying the books", move |j| {
                    let n = card::stock_books(&d, &p, j)?;
                    Ok(Box::new(move |a: &mut App| a.good(format!("{n} books copied to {}", p.display()))))
                });
            }
        }
        ui.add_space(18.0);
        ui.separator();
        ui.label(RichText::new("Put a backup on this card").size(18.0).strong());
        ui.label("The original Kobo software, an earlier state of GlyphexOS, or any image of a card. Everything on the card is replaced.");
        if ui.button("Choose a backup…").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("Backup or image", &["zip", "img"]).pick_file() {
                let what = if p.extension().is_some_and(|e| e == "zip") {
                    match card::backup_info(&p) {
                        Ok(b) => format!("a backup of {} ({})", match b.kind.as_str() { "stock" => "the original Kobo software".to_string(), "glyphexos" => format!("GlyphexOS {}", b.version), _ => "a card".into() }, gb(b.size)),
                        Err(e) => return self.error(format!("{e:#}")),
                    }
                } else {
                    "an image".to_string()
                };
                let d = d.clone();
                self.ask = Some(Ask::Yes { title: "Replace everything on the card?".into(), text: format!("{} is {what}. What is on the card now will be gone.", p.file_name().unwrap_or_default().to_string_lossy()), ok: "Write it".into(), danger: true, then: Box::new(move |a| {
                    a.fs = None;
                    a.start("Writing the backup", move |j| {
                        card::restore(&p, &d, j)?;
                        let i = card::identify(&d)?;
                        Ok(Box::new(move |a: &mut App| {
                            let n = a.card.take().map(|c| c.0).unwrap_or_default();
                            a.opened(n, d, i);
                            a.good("The card is ready. It was read back and is the same as the backup.")
                        }))
                    })
                }) });
            }
        }
    }

    fn page_install(&mut self, ui: &mut egui::Ui) {
        title(ui, "Install or update GlyphexOS");
        let Some((_, d, i)) = &self.card else { return need_card(ui) };
        let (d, i) = (d.clone(), i.clone());
        ui.label(RichText::new("1.  Which version").strong());
        ui.horizontal(|ui| {
            if ui.button("Look up the newest").clicked() {
                self.start("Asking GitHub", |_| {
                    let r = card::latest()?;
                    Ok(Box::new(move |a: &mut App| {
                        a.release = Some(r);
                        a.gxu = None
                    }))
                });
            }
            if ui.button("Use a file (.gxu)…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("GlyphexOS", &["gxu"]).pick_file() {
                    self.gxu = Some(p);
                    self.release = None;
                }
            }
            match (&self.release, &self.gxu) {
                (Some(r), _) => ui.label(format!("GlyphexOS {} ({})", r.version, gb(r.size))),
                (_, Some(p)) => ui.label(p.file_name().unwrap_or_default().to_string_lossy()),
                _ => ui.label(""),
            };
        });
        if let Some(r) = &self.release {
            ui.label(RichText::new(&r.notes).weak());
        }
        ui.add_space(10.0);
        ui.label(RichText::new("2.  The parts of your reader").strong());
        ui.label("The boot loader, the calibration and the waveform of the screen belong to your reader and nobody may hand them out. They come from the card itself, or from the backup of your original card.");
        ui.horizontal(|ui| {
            if i.complete {
                ui.colored_label(GREEN, "This card has them.");
            } else {
                ui.label("This card does not have them.");
            }
            if ui.button("Use a backup…").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Backup", &["zip"]).pick_file() {
                    match card::backup_info(&p) {
                        Ok(b) if b.has_boot => self.backup = Some((p, b)),
                        Ok(_) => self.error("This backup has no boot area: it is not of a Kobo card."),
                        Err(e) => self.error(format!("{e:#}")),
                    }
                }
            }
            if let Some((p, b)) = &self.backup {
                ui.label(format!("{}{}", p.file_name().unwrap_or_default().to_string_lossy(), if b.has_wifi { "" } else { " (without the Wi-Fi firmware)" }));
            }
        });
        ui.add_space(10.0);
        ui.label(RichText::new("3.  Go").strong());
        let ready = self.release.is_some() || self.gxu.is_some();
        let parts = i.complete || self.backup.is_some();
        ui.horizontal(|ui| {
            if i.kind == Kind::Glyphex && ui.add_enabled(ready && i.complete, big("Update or repair, keep my files")).clicked() {
                self.go_install(d.clone(), false);
            }
            if ui.add_enabled(ready && parts, big("Install, erase the card")).clicked() {
                let d = d.clone();
                let text = if i.kind == Kind::Stock { "The original software, its books and settings on this card will be gone. Did you make a backup first? Without one there is no way back." } else { "Everything on the card, books and settings too, will be gone." };
                self.ask = Some(Ask::Yes { title: "Erase the card and install GlyphexOS?".into(), text: text.into(), ok: "Install".into(), danger: true, then: Box::new(move |a| a.go_install(d, true)) });
            }
        });
        if i.kind == Kind::Glyphex {
            ui.label(RichText::new("The reader can also update itself over Wi-Fi. Use this when it does not start any more.").weak());
        }
    }
    fn go_install(&mut self, d: Dev, erase: bool) {
        let (rel, gxu, backup) = (self.release.clone(), self.gxu.clone(), self.backup.as_ref().map(|b| b.0.clone()));
        self.fs = None;
        self.start(if erase { "Installing GlyphexOS" } else { "Updating GlyphexOS" }, move |j| {
            let file = match (gxu, rel) {
                (Some(p), _) => p,
                (None, Some(r)) => {
                    let p = cache_dir().join(format!("glyphexos-{}.gxu", r.version));
                    card::download(&r, &p, j)?;
                    p
                }
                _ => anyhow::bail!("choose a version first"),
            };
            let v = if erase {
                let mut parts = match &backup {
                    Some(b) => card::parts_of_backup(b)?,
                    None => card::parts_of_card(&d)?,
                };
                if parts.wifi.is_none() {
                    parts.wifi = card::wifi_data(&d).ok();
                }
                let wifi = parts.wifi.is_some();
                let v = card::install(&d, &parts, &file, j)?;
                if wifi { v } else { format!("{v}, but without the Wi-Fi firmware, so Wi-Fi will not work. Install it with the backup of your original card") }
            } else {
                card::repair(&d, &file, j)?
            };
            let i = card::identify(&d)?;
            Ok(Box::new(move |a: &mut App| {
                let n = a.card.take().map(|c| c.0).unwrap_or_default();
                a.opened(n, d, i);
                a.good(format!("GlyphexOS {v} is on the card. Put it into the reader and switch it on."))
            }))
        });
    }

    fn user_row(&mut self, ui: &mut egui::Ui) {
        if self.users.len() > 1 {
            ui.horizontal(|ui| {
                ui.label("Whose:");
                let before = self.user.clone();
                for u in self.users.clone() {
                    ui.selectable_value(&mut self.user, u.clone(), u);
                }
                if before != self.user {
                    self.set_user()
                }
            });
        }
    }

    /// A folder with its files; books: only what belongs there, and covers the library's own folders.
    fn browser(&mut self, ui: &mut egui::Ui, books: bool) {
        let root = if books { format!("/home/{}/Books", self.user) } else { "/".to_string() };
        let b = if books { &mut self.books } else { &mut self.files };
        if b.stale {
            let p = b.path.clone();
            let l = self.with(|fs| if fs.exists(&p) { fs.list(&p) } else { Ok(vec![]) }).unwrap_or_default();
            let b = if books { &mut self.books } else { &mut self.files };
            b.list = l;
            b.picked.clear();
            b.stale = false;
        }
        let (path, picked) = { let b = if books { &self.books } else { &self.files }; (b.path.clone(), b.picked.clone()) };
        macro_rules! br { () => { if books { &mut self.books } else { &mut self.files } } }
        ui.horizontal_wrapped(|ui| {
            // where we are, each part a way back
            let rel = path.strip_prefix(root.trim_end_matches('/')).unwrap_or("").trim_matches('/').to_string();
            if ui.link(if books { "Books" } else { "Card" }).clicked() {
                let b = br!();
                b.path = root.clone();
                b.stale = true;
            }
            let mut p = root.trim_end_matches('/').to_string();
            for part in rel.split('/').filter(|x| !x.is_empty()) {
                ui.label("›");
                p = format!("{p}/{part}");
                if ui.link(part).clicked() {
                    let b = br!();
                    b.path = p.clone();
                    b.stale = true;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add files…").clicked() {
                if let Some(l) = rfd::FileDialog::new().pick_files() {
                    self.import(l, path.clone(), books)
                }
            }
            if ui.button("Add a folder…").clicked() {
                if let Some(l) = rfd::FileDialog::new().pick_folder() {
                    self.import(vec![l], path.clone(), books)
                }
            }
            if ui.button("New folder").clicked() {
                let p = path.clone();
                self.ask = Some(Ask::Line { title: "Name of the folder".into(), value: String::new(), then: Box::new(move |a, n| {
                    a.change(|fs| fs.mkdir(&join(&p, &clean(&n))));
                    a.books.stale = true;
                    a.files.stale = true;
                }) });
            }
            let one = picked.len() == 1;
            if ui.add_enabled(one, egui::Button::new("Rename")).clicked() {
                let old = picked.iter().next().unwrap().clone();
                let p = path.clone();
                self.ask = Some(Ask::Line { title: "New name".into(), value: old.clone(), then: Box::new(move |a, n| {
                    let (from, to) = (join(&p, &old), join(&p, &clean(&n)));
                    if a.change(|fs| fs.rename(&from, &to)).is_some() {
                        a.moved(&from, &to)
                    }
                    a.books.stale = true;
                    a.files.stale = true;
                }) });
            }
            if ui.add_enabled(!picked.is_empty(), egui::Button::new("Move to…")).clicked() {
                let p = path.clone();
                let l = picked.clone();
                let start = path.strip_prefix(root.trim_end_matches('/')).unwrap_or("").trim_matches('/').to_string();
                let base = root.trim_end_matches('/').to_string();
                self.ask = Some(Ask::Line { title: "Folder to move to (a/b is made if it is not there)".into(), value: start, then: Box::new(move |a, n| {
                    let to = n.split('/').map(clean).filter(|x| !x.is_empty()).fold(base, |p, x| format!("{p}/{x}"));
                    for f in l {
                        let (x, y) = (join(&p, &f), join(&to, &f));
                        if a.change(|fs| fs.rename(&x, &y)).is_some() {
                            a.moved(&x, &y)
                        }
                    }
                    a.books.stale = true;
                    a.files.stale = true;
                }) });
            }
            if ui.add_enabled(!picked.is_empty(), egui::Button::new("Copy to the computer…")).clicked() {
                if let Some(to) = rfd::FileDialog::new().pick_folder() {
                    let l: Vec<String> = picked.iter().map(|n| join(&path, n)).collect();
                    self.export(l, to)
                }
            }
            if ui.add_enabled(!picked.is_empty(), egui::Button::new(RichText::new("Delete").color(RED))).clicked() {
                let p = path.clone();
                let l = picked.clone();
                self.ask = Some(Ask::Yes { title: format!("Delete {}?", if l.len() == 1 { format!("“{}”", l.iter().next().unwrap()) } else { format!("{} things", l.len()) }), text: "It is gone from the card for good.".into(), ok: "Delete".into(), danger: true, then: Box::new(move |a| {
                    a.change(|fs| {
                        for f in &l {
                            fs.remove(&join(&p, f))?
                        }
                        Ok(())
                    });
                    a.books.stale = true;
                    a.files.stale = true;
                }) });
            }
        });
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter by name").desired_width(260.0));
        let f = self.filter.to_lowercase();
        let b = if books { &self.books } else { &self.files };
        let rows: Vec<Entry> = b.list.iter().filter(|e| (f.is_empty() || e.name.to_lowercase().contains(&f)) && !(books && e.name.starts_with('.'))).cloned().collect();
        let mut go = None;
        let h = 26.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("list", books)).show_rows(ui, h, rows.len(), |ui, r| {
            ui.spacing_mut().button_padding.y = 2.0;
            for e in &rows[r] {
                ui.horizontal(|ui| {
                    ui.set_height(h);
                    let b = br!();
                    let mut on = b.picked.contains(&e.name);
                    if ui.checkbox(&mut on, "").changed() {
                        if on { b.picked.insert(e.name.clone()); } else { b.picked.remove(&e.name); }
                    }
                    if e.dir {
                        if ui.link(RichText::new(format!("{}/", e.name)).strong()).clicked() {
                            go = Some(join(&b.path, &e.name))
                        }
                    } else if ui.selectable_label(on, &e.name).clicked() {
                        if on { b.picked.remove(&e.name); } else { b.picked.insert(e.name.clone()); }
                    }
                    if !e.dir {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(gb(e.size)).weak()));
                    }
                });
            }
        });
        if let Some(p) = go {
            let b = br!();
            b.path = p;
            b.stale = true;
            self.filter.clear();
        }
        if rows.is_empty() {
            ui.label("Nothing here.");
        }
    }
    /// Books that moved keep their collections and favourites.
    fn moved(&mut self, from: &str, to: &str) {
        let Some(l) = &mut self.library else { return };
        fn walk(v: &mut Val, a: &str, b: &str, hit: &mut bool) {
            let fix = |s: &mut String, hit: &mut bool| {
                if s == a || s.starts_with(&format!("{a}/")) {
                    *s = format!("{b}{}", &s[a.len()..]);
                    *hit = true;
                }
            };
            match v {
                Val::Str(s) => fix(s, hit),
                Val::Tab(t) => t.iter_mut().for_each(|(k, v)| {
                    if let Val::Str(s) = k {
                        fix(s, hit)
                    }
                    walk(v, a, b, hit)
                }),
                _ => {}
            }
        }
        let mut hit = false;
        walk(&mut l.val, from, to, &mut hit);
        // the system's list of how far each book was read
        let p = format!("/home/{}/.local/share/glyphex/reading.tsv", self.user);
        let (f, t) = (from.to_string(), to.to_string());
        self.change(|fs| {
            if !fs.exists(&p) {
                return Ok(());
            }
            let s = String::from_utf8_lossy(&fs.read(&p)?).to_string();
            let n: String = s.lines().map(|l| l.split('\t').map(|c| if c == f || c.starts_with(&format!("{f}/")) { format!("{t}{}", &c[f.len()..]) } else { c.to_string() }).collect::<Vec<_>>().join("\t") + "\n").collect();
            if n != s { fs.write(&p, n.as_bytes()) } else { Ok(()) }
        });
        if hit {
            self.save_library()
        }
    }
    fn import(&mut self, list: Vec<PathBuf>, to: String, books: bool) {
        let Some(fs) = self.fs.clone() else { return };
        self.start("Copying to the card", move |j| {
            let mut all: Vec<(PathBuf, String)> = vec![];
            fn walk(p: &std::path::Path, rel: String, books: bool, out: &mut Vec<(PathBuf, String)>) -> Result<()> {
                if p.is_dir() {
                    for e in std::fs::read_dir(p)? {
                        let e = e?;
                        let n = e.file_name().to_string_lossy().to_string();
                        if !n.starts_with('.') {
                            walk(&e.path(), format!("{rel}/{n}"), books, out)?
                        }
                    }
                } else if !books || card::is_book(&rel) {
                    out.push((p.to_path_buf(), rel))
                }
                Ok(())
            }
            for p in &list {
                walk(p, p.file_name().context("no name")?.to_string_lossy().to_string(), books, &mut all)?;
            }
            let total: u64 = all.iter().filter_map(|f| f.0.metadata().ok()).map(|m| m.len()).sum();
            j.begin("Copying", total);
            let n = all.len();
            let mut err = None;
            for (p, rel) in all {
                j.say(&rel);
                let mut f = std::fs::File::open(&p)?;
                let len = f.metadata()?.len();
                let r = fs.lock().unwrap().write_from(&join(&to, &rel), &mut f, len).and_then(|_| j.add(len));
                if let Err(e) = r {
                    err = Some(e.context(rel));
                    break;
                }
            }
            fs.lock().unwrap().sync()?;
            if let Some(e) = err {
                return Err(e);
            }
            Ok(Box::new(move |a: &mut App| {
                a.books.stale = true;
                a.files.stale = true;
                a.good(format!("{n} files copied to the card"))
            }))
        });
    }
    fn export(&mut self, list: Vec<String>, to: PathBuf) {
        let Some(fs) = self.fs.clone() else { return };
        self.start("Copying to the computer", move |j| {
            fn walk(fs: &mut Store, p: &str, to: &std::path::Path, j: &Job, n: &mut usize) -> Result<()> {
                let name = p.rsplit('/').next().unwrap_or("card");
                let ino = fs.lookup(p)?.context("gone")?;
                if let Ok(l) = fs.read_dir_ino(ino) {
                    let d = to.join(clean(name));
                    std::fs::create_dir_all(&d)?;
                    for e in l {
                        if !e.link {
                            walk(fs, &join(p, &e.name), &d, j, n)?
                        }
                    }
                } else {
                    j.say(name);
                    let mut f = std::fs::File::create(to.join(clean(name)))?;
                    fs.read_to(ino, &mut |b| {
                        j.add(0)?;
                        Ok(std::io::Write::write_all(&mut f, b)?)
                    })?;
                    *n += 1;
                }
                Ok(())
            }
            let mut n = 0;
            for p in list {
                walk(&mut fs.lock().unwrap(), &p, &to, j, &mut n)?;
            }
            Ok(Box::new(move |a: &mut App| a.good(format!("{n} files copied to {}", to.display()))))
        });
    }

    fn page_books(&mut self, ui: &mut egui::Ui) {
        title(ui, "Books");
        if self.fs.is_none() {
            return need_glyphex(ui);
        }
        if self.users.is_empty() {
            ui.label("The home folders on this card are encrypted. Open them under “Encrypted homes”.");
            return;
        }
        self.user_row(ui);
        if self.organize.is_some() {
            return self.organize_review(ui);
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Folders become series. Comics belong into Manga/<series>/Chapter 01.cbz.").weak());
            if ui.button("Organize the books here…").on_hover_text("Names from the books' own information: Title - Author (Year), series into their folder as 01 - Title - Author (Year)").clicked() {
                self.organize_reader();
            }
            if ui.button("Organize a folder on this computer…").clicked() {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.organize_computer(p);
                }
            }
        });
        egui::Panel::right("collections").resizable(true).default_size(250.0).show(ui, |ui| self.collections(ui));
        egui::CentralPanel::default().show(ui, |ui| self.browser(ui, true));
    }
    fn organize_reader(&mut self) {
        let Some(fs) = self.fs.clone() else { return };
        let root = self.books.path.clone();
        self.start("Reading the books", move |j| {
            fn walk(fs: &mut Store, dir: &str, rel: &str, out: &mut Vec<String>) {
                for e in fs.list(dir).unwrap_or_default() {
                    let r = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
                    if e.dir && !e.name.starts_with('.') {
                        walk(fs, &join(dir, &e.name), &r, out)
                    } else if !e.dir {
                        out.push(r)
                    }
                }
            }
            let mut files = vec![];
            walk(&mut fs.lock().unwrap(), &root, "", &mut files);
            j.begin("Reading", files.len() as u64);
            let moves = crate::organize::plan(&files, &mut |rel| {
                j.say(rel);
                j.add(1)?;
                fs.lock().unwrap().read(&join(&root, rel))
            });
            Ok(Box::new(move |a: &mut App| {
                if moves.is_empty() {
                    a.good("Every book here already has a good name.")
                } else {
                    a.organize = Some(Organize { root: OrgRoot::Reader(root), moves })
                }
            }))
        });
    }
    fn organize_computer(&mut self, root: PathBuf) {
        self.start("Reading the books", move |j| {
            fn walk(dir: &std::path::Path, rel: &str, out: &mut Vec<String>) {
                for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    let r = if rel.is_empty() { n.clone() } else { format!("{rel}/{n}") };
                    if e.path().is_dir() && !n.starts_with('.') {
                        walk(&e.path(), &r, out)
                    } else {
                        out.push(r)
                    }
                }
            }
            let mut files = vec![];
            walk(&root, "", &mut files);
            j.begin("Reading", files.len() as u64);
            let moves = crate::organize::plan(&files, &mut |rel| {
                j.say(rel);
                j.add(1)?;
                Ok(std::fs::read(root.join(rel))?)
            });
            Ok(Box::new(move |a: &mut App| {
                if moves.is_empty() {
                    a.good("Every book there already has a good name.")
                } else {
                    a.organize = Some(Organize { root: OrgRoot::Computer(root), moves })
                }
            }))
        });
    }
    fn organize_review(&mut self, ui: &mut egui::Ui) {
        let (n, total, place) = {
            let o = self.organize.as_ref().unwrap();
            (o.moves.iter().filter(|m| m.take).count(), o.moves.len(), match &o.root { OrgRoot::Reader(p) => p.clone(), OrgRoot::Computer(p) => p.display().to_string() })
        };
        ui.label(RichText::new(format!("New names for {n} of {total} books in {place}")).size(18.0).strong());
        ui.label(RichText::new("From each book's own information. Names you gave yourself (Title - Author) are not ticked. Nothing is deleted.").weak());
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0, big("Rename")).clicked() {
                let o = self.organize.take().unwrap();
                let moves: Vec<_> = o.moves.into_iter().filter(|m| m.take).collect();
                match o.root {
                    OrgRoot::Computer(root) => {
                        let mut done = 0;
                        for m in &moves {
                            let to = root.join(&m.to);
                            if let Some(d) = to.parent() {
                                let _ = std::fs::create_dir_all(d);
                            }
                            if !to.exists() && std::fs::rename(root.join(&m.from), &to).is_ok() {
                                done += 1
                            }
                        }
                        self.good(format!("{done} books renamed."));
                    }
                    OrgRoot::Reader(root) => {
                        let mut done = 0;
                        for m in &moves {
                            let (a, b) = (join(&root, &m.from), join(&root, &m.to));
                            if let Some((dir, _)) = b.rsplit_once('/') {
                                let d = dir.to_string();
                                self.with(|fs| if fs.exists(&d) { Ok(0) } else { fs.mkdir(&d) });
                            }
                            if self.change(|fs| fs.rename(&a, &b)).is_some() {
                                self.moved(&a, &b);
                                done += 1
                            }
                        }
                        if let Some(f) = self.fs.clone() {
                            if let Some(n) = f.lock().unwrap().net() {
                                n.ftp.rescan()
                            }
                        }
                        self.books.stale = true;
                        self.good(format!("{done} books renamed on the reader."));
                    }
                }
            }
            if ui.button("Cancel").clicked() {
                self.organize = None;
            }
            if ui.button("Tick all").clicked() {
                for m in &mut self.organize.as_mut().unwrap().moves {
                    m.take = true
                }
            }
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("org").num_columns(2).striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                if let Some(o) = &mut self.organize {
                    for m in &mut o.moves {
                        ui.checkbox(&mut m.take, "");
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&m.to).strong());
                            ui.label(RichText::new(format!("was {}", m.from)).weak());
                        });
                        ui.end_row();
                    }
                }
            });
        });
    }
    fn collections(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Categories").size(18.0).strong());
        ui.label(RichText::new("The collections of the library on the reader.").weak());
        let picked: Vec<String> = self.books.picked.iter().map(|n| join(&self.books.path, n)).collect();
        let Some(l) = &mut self.library else { return };
        let mut cols: Vec<(String, Vec<String>)> = l.val.get("collections").map(|c| c.list().iter().map(|c| (c.get("name").and_then(|n| n.str()).unwrap_or("?").to_string(), c.get("items").map(|i| i.list().iter().filter_map(|x| x.str().map(|s| s.to_string())).collect()).unwrap_or_default())).collect()).unwrap_or_default();
        let mut changed = false;
        let mut ask = None;
        egui::ScrollArea::vertical().id_salt("cols").max_height(ui.available_height() - 110.0).show(ui, |ui| {
            let mut del = None;
            for (i, (n, items)) in cols.iter_mut().enumerate() {
                let open = l.current == Some(i);
                if ui.selectable_label(open, format!("{n}   {}", items.len())).clicked() {
                    l.current = if open { None } else { Some(i) }
                }
                if open {
                    ui.indent(i, |ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button("Rename").clicked() {
                                ask = Some((i, n.clone()))
                            }
                            if ui.small_button("Delete").clicked() {
                                del = Some(i)
                            }
                        });
                        let mut gone = None;
                        for (k, p) in items.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.small_button("✕").clicked() {
                                    gone = Some(k)
                                }
                                ui.label(RichText::new(p.strip_prefix("series:").unwrap_or(p.rsplit('/').next().unwrap_or(p))).small());
                            });
                        }
                        if let Some(k) = gone {
                            items.remove(k);
                            changed = true
                        }
                    });
                }
            }
            if let Some(i) = del {
                cols.remove(i);
                l.current = None;
                changed = true
            }
        });
        let cur = l.current;
        if ui.add_enabled(cur.is_some() && !picked.is_empty(), egui::Button::new("Add the chosen books")).clicked() {
            let items = &mut cols[cur.unwrap()].1;
            let mut files = vec![];
            let fs = self.fs.clone().unwrap();
            let mut fs = fs.lock().unwrap();
            fn walk(fs: &mut Store, p: &str, out: &mut Vec<String>) {
                match fs.list(p) {
                    Ok(l) => l.iter().for_each(|e| walk(fs, &join(p, &e.name), out)),
                    Err(_) if card::is_book(p) => out.push(p.to_string()),
                    _ => {}
                }
            }
            picked.iter().for_each(|p| walk(&mut fs, p, &mut files));
            for f in files {
                if !items.contains(&f) {
                    items.push(f);
                    changed = true
                }
            }
        }
        if ui.button("New category").clicked() {
            ask = Some((usize::MAX, String::new()))
        }
        let store = |l: &mut Library, cols: Vec<(String, Vec<String>)>| {
            let v = Val::from_list(cols.into_iter().map(|(n, i)| Val::Tab(vec![(Val::Str("items".into()), Val::from_list(i.into_iter().map(Val::Str).collect())), (Val::Str("name".into()), Val::Str(n))])).collect());
            l.val.set("collections", v)
        };
        if changed {
            store(l, cols);
            self.save_library();
        } else if let Some((i, n)) = ask {
            self.ask = Some(Ask::Line { title: "Name of the category".into(), value: n, then: Box::new(move |a, n| {
                if let Some(l) = &mut a.library {
                    if i == usize::MAX { cols.push((n, vec![])) } else { cols[i].0 = n }
                    store(l, cols);
                }
                a.save_library()
            }) });
        }
    }

    fn page_files(&mut self, ui: &mut egui::Ui) {
        title(ui, "All files");
        if self.fs.is_none() {
            return need_glyphex(ui);
        }
        ui.label(RichText::new("Everything on the card. /usr and /boot are the system: leave them alone unless you know why.").weak());
        self.browser(ui, false);
    }

    fn page_settings(&mut self, ui: &mut egui::Ui) {
        title(ui, "Settings");
        if self.fs.is_none() {
            return need_glyphex(ui);
        }
        self.user_row(ui);
        let mut set: Vec<(&str, String)> = vec![];
        egui::Grid::new("set").num_columns(2).spacing([30.0, 10.0]).show(ui, |ui| {
            let mut pick = |ui: &mut egui::Ui, label: &str, key: &'static str, normal: &str, opts: &[(String, String)], this: &App| {
                ui.label(label);
                let mut now = this.conf_get(key);
                if now.is_empty() {
                    now = normal.into()
                }
                let name = opts.iter().find(|o| o.0 == now).map(|o| o.1.clone()).unwrap_or(now.clone());
                egui::ComboBox::from_id_salt(key).width(280.0).selected_text(name).show_ui(ui, |ui| {
                    for (v, n) in opts {
                        if ui.selectable_label(*v == now, n).clicked() {
                            set.push((key, v.clone()))
                        }
                    }
                });
                ui.end_row();
            };
            let o = |l: &[(&str, &str)]| l.iter().map(|x| (x.0.to_string(), x.1.to_string())).collect::<Vec<_>>();
            let m = |t: &str| self.managers.iter().filter(|x| x.2 == t).map(|x| (x.0.clone(), x.1.clone())).collect::<Vec<_>>();
            pick(ui, "Language", "system.language", "en", &LANGS.iter().map(|x| (x.0.to_string(), x.1.to_string())).collect::<Vec<_>>(), self);
            pick(ui, "Home screen", "system.home", "org.glyphex.atrium", &m("home"), self);
            pick(ui, "Reading app", "reading.manager", "org.glyphex.lectern", &m("reader"), self);
            pick(ui, "Wi-Fi at the start", "wifi.enabled", "0", &o(&[("0", "Off"), ("1", "On")]), self);
            pick(ui, "Check for updates by itself", "system.update_auto", "1", &o(&[("1", "Yes"), ("0", "No")]), self);
            pick(ui, "Screen the right way up", "display.rotation", "cw", &o(&[("cw", "Normal"), ("ccw", "Turned by 180°")]), self);
        });
        for (k, v) in set {
            self.conf_set(k, &v)
        }
        ui.add_space(6.0);
        egui::CollapsingHeader::new("The settings file (/etc/glyphex.conf)").show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(ui.available_height() - 60.0).show(ui, |ui| {
                if ui.add(egui::TextEdit::multiline(&mut self.conf).code_editor().desired_width(f32::INFINITY)).changed() {
                    self.conf_dirty = true
                }
            });
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(self.conf_dirty, big("Save")).clicked() {
                if self.is_net() {
                    // over Wi-Fi: each change through the running system (it would write its own file over ours)
                    let kv = |t: &str| -> Vec<(String, String)> {
                        t.lines().filter(|l| !l.trim_start().starts_with('#')).filter_map(|l| l.split_once('=')).map(|(a, b)| (a.trim().to_string(), b.trim().to_string())).collect()
                    };
                    let (old, new) = (kv(&self.conf_orig), kv(&self.conf));
                    let changed: Vec<(String, String)> = new.into_iter().filter(|(k, v)| old.iter().find(|(a, _)| a == k).map(|x| &x.1) != Some(v)).collect();
                    let f = self.fs.clone().unwrap();
                    let mut errs = vec![];
                    for (k, v) in &changed {
                        if let Err(e) = f.lock().unwrap().net().unwrap().ftp.set(k, v) {
                            errs.push(format!("{e:#}"))
                        }
                    }
                    if errs.is_empty() {
                        self.conf_orig = self.conf.clone();
                        self.conf_dirty = false;
                        self.good(format!("{} changes made on the reader; they apply at once.", changed.len()));
                    } else {
                        self.error(errs.join("; "));
                    }
                } else {
                    let c = self.conf.clone();
                    if self.change(|fs| fs.write("/etc/glyphex.conf", c.as_bytes())).is_some() {
                        self.conf_dirty = false;
                        self.good("Saved. The reader uses it from the next start.");
                    }
                }
            }
            if ui.add_enabled(self.conf_dirty, egui::Button::new("Undo changes")).clicked() {
                self.load_card()
            }
        });
    }

    fn page_locked(&mut self, ui: &mut egui::Ui) {
        title(ui, "Encrypted homes");
        if self.fs.is_none() {
            return need_glyphex(ui);
        }
        ui.label("Open an encrypted home with its PIN, its password or the recovery key, and copy files out of it. Nothing on the card is changed, and the key is forgotten when you close it.");
        let home = self.with(|fs| fs.list("/home")).unwrap_or_default();
        let names: Vec<String> = home.iter().filter_map(|e| e.name.strip_suffix(".crypt").map(|s| s.to_string())).collect();
        if names.is_empty() {
            ui.label("There are none on this card.");
            return;
        }
        if self.vault.is_none() {
            if !names.contains(&self.vault_user) {
                self.vault_user = names[0].clone()
            }
            ui.horizontal(|ui| {
                for n in names {
                    ui.selectable_value(&mut self.vault_user, n.clone(), n);
                }
            });
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.secret).password(true).hint_text("PIN, password or recovery key").desired_width(320.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Open").clicked() || enter) && !self.secret.is_empty() {
                    let (u, s, fs) = (self.vault_user.clone(), std::mem::take(&mut self.secret), self.fs.clone().unwrap());
                    self.start("Opening", move |j| {
                        j.say("Working out the key");
                        let root = format!("/home/{u}.crypt");
                        let v = Vault::open(&mut *fs.lock().unwrap(), &root, &s)?;
                        let l = v.list(&mut *fs.lock().unwrap(), &root)?;
                        Ok(Box::new(move |a: &mut App| {
                            a.vault = Some(v);
                            a.vault_dir = vec![(String::new(), root)];
                            a.vault_list = l
                        }))
                    });
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let mut to = None;
            for (i, (n, _)) in self.vault_dir.iter().enumerate() {
                if i > 0 {
                    ui.label("›");
                }
                if ui.link(if i == 0 { &self.vault_user } else { n }).clicked() {
                    to = Some(i)
                }
            }
            if let Some(i) = to {
                self.vault_dir.truncate(i + 1);
                self.vault_reload()
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Copy this folder to the computer…").clicked() {
                if let Some(to) = rfd::FileDialog::new().pick_folder() {
                    let dir = self.vault_dir.last().unwrap().clone();
                    self.vault_export(vec![(if dir.0.is_empty() { self.vault_user.clone() } else { dir.0 }, dir.1, None)], to)
                }
            }
            if ui.button("Close").clicked() {
                self.vault = None;
                self.vault_list.clear();
            }
        });
        let mut go = None;
        let mut get = None;
        let dir = self.vault_dir.last().map(|d| d.1.clone()).unwrap_or_default();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 24.0, self.vault_list.len(), |ui, r| {
            for (n, e) in &self.vault_list[r] {
                ui.horizontal(|ui| {
                    if e.dir {
                        if ui.link(RichText::new(format!("{n}/")).strong()).clicked() {
                            go = Some((n.clone(), join(&dir, &e.name)))
                        }
                    } else {
                        if ui.small_button("Copy").clicked() {
                            get = Some((n.clone(), join(&dir, &e.name), Some(e.ino)))
                        }
                        ui.label(n);
                        ui.label(RichText::new(gb(e.size)).weak());
                    }
                });
            }
        });
        if let Some(d) = go {
            self.vault_dir.push(d);
            self.vault_reload()
        }
        if let Some(f) = get {
            if let Some(to) = rfd::FileDialog::new().pick_folder() {
                self.vault_export(vec![f], to)
            }
        }
    }
    fn vault_reload(&mut self) {
        let (Some(fs), Some(v)) = (self.fs.clone(), &self.vault) else { return };
        match v.list(&mut *fs.lock().unwrap(), &self.vault_dir.last().unwrap().1) {
            Ok(l) => self.vault_list = l,
            Err(e) => self.error(format!("{e:#}")),
        }
    }
    fn vault_export(&mut self, list: Vec<(String, String, Option<u32>)>, to: PathBuf) {
        let (Some(fs), Some(v)) = (self.fs.clone(), self.vault.take()) else { return };
        let user = self.vault_user.clone();
        self.start("Copying and decrypting", move |j| {
            fn walk(fs: &mut Store, v: &Vault, name: &str, p: &str, ino: Option<u32>, to: &std::path::Path, j: &Job, n: &mut usize) -> Result<()> {
                if let Some(i) = ino {
                    j.say(name);
                    let mut f = std::fs::File::create(to.join(clean(name)))?;
                    v.read_to(fs, i, &mut |b| {
                        j.add(0)?;
                        Ok(std::io::Write::write_all(&mut f, b)?)
                    })?;
                    *n += 1;
                } else {
                    let d = to.join(clean(name));
                    std::fs::create_dir_all(&d)?;
                    for (x, e) in v.list(fs, p)? {
                        if !e.link {
                            walk(fs, v, &x, &join(p, &e.name), if e.dir { None } else { Some(e.ino) }, &d, j, n)?
                        }
                    }
                }
                Ok(())
            }
            let mut n = 0;
            let r = list.iter().try_for_each(|(a, p, i)| walk(&mut fs.lock().unwrap(), &v, a, p, *i, &to, j, &mut n));
            Ok(Box::new(move |a: &mut App| {
                a.vault = Some(v);
                a.vault_user = user;
                match r {
                    Ok(()) => a.good(format!("{n} files copied to {}", to.display())),
                    Err(e) => a.error(format!("{e:#}")),
                }
            }))
        });
    }

    fn page_repair(&mut self, ui: &mut egui::Ui) {
        title(ui, "Repair and logs");
        if self.fs.is_none() {
            ui.label("If the reader does not start and the card cannot be opened here, put GlyphexOS on it again under “Install or update”, or a backup.");
            return need_glyphex(ui);
        }
        ui.label("When something goes wrong, the log says what happened. Attach it to a bug report.");
        ui.horizontal_wrapped(|ui| {
            for (n, p) in [("Last start", "/var/log/latest.log"), ("Very first lines", "/var/log/early.log"), ("Hardware", "/var/log/hardware.txt"), ("Last crash", "/var/log/panic.log"), ("Battery", "/var/log/power.log")] {
                if ui.selectable_label(self.log.0 == n, n).clicked() {
                    let t = self.with(|fs| {
                        let mut p = p.to_string();
                        // latest.log points at the newest one
                        let l = fs.list("/var/log")?;
                        if let Some(e) = l.iter().find(|e| join("/var/log", &e.name) == p && e.link) {
                            let t = String::from_utf8_lossy(&fs.read_ino(e.ino)?).to_string();
                            p = if t.starts_with('/') { t } else { join("/var/log", &t) };
                        }
                        Ok(if fs.exists(&p) { String::from_utf8_lossy(&fs.read(&p)?).trim_end_matches(|c: char| c == '\0' || c.is_whitespace()).to_string() } else { "There is none.".into() })
                    });
                    self.log = (n.into(), t.unwrap_or_default());
                }
            }
            if ui.button("Save all logs…").clicked() {
                if let Some(to) = rfd::FileDialog::new().pick_folder() {
                    self.export(vec!["/var/log".into()], to)
                }
            }
        });
        let h = (ui.available_height() - 230.0).max(120.0);
        egui::ScrollArea::both().max_height(h).auto_shrink([false, false]).id_salt("log").stick_to_bottom(false).show(ui, |ui| {
            let lines: Vec<&str> = self.log.1.lines().collect();
            for l in lines.iter().take(6000) {
                ui.add(egui::Label::new(RichText::new(*l).monospace().size(12.0)).extend());
            }
        });
        ui.separator();
        ui.label(RichText::new("If it does not start properly").strong());
        ui.horizontal_wrapped(|ui| {
            let mut act = |ui: &mut egui::Ui, label: &str, title: &str, text: &str, f: Box<dyn FnOnce(&mut App)>| {
                if ui.button(label).clicked() {
                    self.ask = Some(Ask::Yes { title: title.into(), text: text.into(), ok: "Do it".into(), danger: false, then: f })
                }
            };
            act(ui, "Use the built-in home screen", "Go back to the built-in home screen and reading app?", "Helpful when another one crashes at every start.", Box::new(|a| {
                a.conf_set("system.home", "org.glyphex.atrium");
                a.conf_set("reading.manager", "org.glyphex.lectern");
                let c = a.conf.clone();
                if a.change(|fs| fs.write("/etc/glyphex.conf", c.as_bytes())).is_some() {
                    a.conf_dirty = false;
                    a.done()
                }
            }));
            act(ui, "Set all apps aside", "Move all apps out of the way?", "They go into the folder “Apps off” in the home. Their data stays. Move them back under “All files” when you know which one it was.", Box::new(|a| {
                let us = a.users.clone();
                a.change(|fs| {
                    for u in us {
                        let (x, y) = (format!("/home/{u}/Apps"), format!("/home/{u}/Apps off"));
                        if fs.exists(&x) && !fs.exists(&y) {
                            fs.rename(&x, &y)?;
                            fs.mkdir(&x)?;
                        }
                    }
                    Ok(())
                });
                a.done()
            }));
            act(ui, "Reset all settings", "Reset all settings?", "The reader starts with the settings of a new installation. Books, apps and people stay. The old file is kept as glyphex.conf.old.", Box::new(|a| {
                let keep: Vec<(String, String)> = ["system.user", "system.setup_done", "system.language", "touch.swap_xy", "touch.invert_x", "touch.invert_y"].iter().map(|k| (k.to_string(), a.conf_get(k))).filter(|x| !x.1.is_empty()).collect();
                a.change(|fs| {
                    fs.remove("/etc/glyphex.conf.old")?;
                    fs.rename("/etc/glyphex.conf", "/etc/glyphex.conf.old")?;
                    fs.write("/etc/glyphex.conf", include_bytes!("../assets/glyphex.conf"))
                });
                a.load_card();
                for (k, v) in keep {
                    a.conf_set(&k, &v)
                }
                let c = a.conf.clone();
                a.change(|fs| fs.write("/etc/glyphex.conf", c.as_bytes()));
                a.conf_dirty = false;
                a.done()
            }));
            act(ui, "Forget a PIN", "Take the PIN or password away?", "For everybody whose home is not encrypted. An encrypted home stays locked: without its PIN, password or recovery key nobody can open it, this program neither.", Box::new(|a| {
                a.change(|fs| {
                    let p = "/etc/glyphex/users.conf";
                    let s = String::from_utf8_lossy(&fs.read(p)?).to_string();
                    let mut out = String::new();
                    for (k, part) in s.split("\n[").enumerate() {
                        let locked = part.lines().any(|l| l.replace(' ', "") == "encrypted=1");
                        let part = if locked { part.to_string() } else { part.lines().map(|l| if l.starts_with("lock ") { "lock = none".to_string() } else if l.starts_with("verifier ") { "verifier = ".into() } else if l.starts_with("salt ") { "salt = ".into() } else { l.to_string() }).collect::<Vec<_>>().join("\n") };
                        if k > 0 {
                            out.push_str("\n[")
                        }
                        out.push_str(&part);
                    }
                    if !out.ends_with('\n') {
                        out.push('\n')
                    }
                    fs.write(p, out.as_bytes())?;
                    fs.remove("/var/lib/glyphex/lock-fails")
                });
                a.done()
            }));
            act(ui, "Drop a stuck update", "Delete the files of an unfinished update?", "The reader starts with the system it has. It can look for updates again afterwards.", Box::new(|a| {
                a.change(|fs| fs.remove("/var/lib/glyphex/update"));
                a.done()
            }));
            if ui.button("Put the system files back").clicked() {
                self.page = Page::Install
            }
        });
    }

    fn page_about(&mut self, ui: &mut egui::Ui) {
        title(ui, "GlyphexOS Desktop");
        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
        ui.label("Looks after the SD card of a Kobo Clara HD that runs GlyphexOS: backups, installing, the way back to the original software, books, settings, encrypted homes and repairs.");
        ui.label("Like GlyphexOS itself, this program was largely written with AI (Claude by Anthropic), and largely for personal use. If you have a problem with that, simply don't use it.");
        ui.label("It sends nothing anywhere. It asks GitHub for the newest version when you press that button, and that is all it uses the internet for.");
        ui.hyperlink_to("github.com/GlyphexOS", "https://github.com/GlyphexOS");
        ui.label(RichText::new("Free software under the GNU GPL v3. Not affiliated with Rakuten Kobo. You use it at your own risk.").weak());
    }
}

const RED: Color32 = Color32::from_rgb(200, 60, 50);
const GREEN: Color32 = Color32::from_rgb(40, 140, 80);
const LANGS: [(&str, &str); 24] = [("en", "English"), ("ar", "العربية"), ("cs", "Čeština"), ("de", "Deutsch"), ("el", "Ελληνικά"), ("es", "Español"), ("fa", "فارسی"), ("fr", "Français"), ("he", "עברית"), ("hi", "हिन्दी"), ("id", "Bahasa Indonesia"), ("it", "Italiano"), ("ja", "日本語"), ("ko", "한국어"), ("nl", "Nederlands"), ("pl", "Polski"), ("pt", "Português"), ("ru", "Русский"), ("sv", "Svenska"), ("th", "ไทย"), ("tr", "Türkçe"), ("uk", "Українська"), ("vi", "Tiếng Việt"), ("zh", "中文")];

fn big(t: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(t).size(16.5).strong()).min_size(egui::vec2(0.0, 38.0))
}
fn title(ui: &mut egui::Ui, t: &str) {
    ui.label(RichText::new(t).size(25.0).strong());
}
fn need_card(ui: &mut egui::Ui) {
    ui.label("Open a card first, under “Card”.");
}
fn need_glyphex(ui: &mut egui::Ui) {
    ui.label("This needs a card with GlyphexOS. Open one under “Card”.");
}
/// A name that every file system takes.
fn clean(s: &str) -> String {
    let t: String = s.chars().map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { ' ' } else { c }).collect();
    t.trim().trim_end_matches('.').to_string()
}
fn manifest(b: &[u8]) -> Option<(String, String, String)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(b)).ok()?;
    let mut s = String::new();
    std::io::Read::read_to_string(&mut z.by_name("manifest.ini").ok()?, &mut s).ok()?;
    let g = |k: &str| s.lines().find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|x| x.1.trim().to_string())).unwrap_or_default();
    Some((g("id"), g("name"), g("type")))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // a job that has ended
        if let Some(t) = &self.task {
            if let Ok(r) = t.rx.try_recv() {
                self.task = None;
                match r {
                    Ok(f) => f(self),
                    Err(e) => self.error(format!("{e:#}")),
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(150));
            }
        }
        // files dropped on the window go into the folder that is open
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() && self.task.is_none() && self.fs.is_some() {
            match self.page {
                Page::Books => self.import(dropped, self.books.path.clone(), true),
                Page::Files => self.import(dropped, self.files.path.clone(), false),
                _ => {}
            }
        }
        let busy = self.task.is_some();
        egui::Panel::left("pages").resizable(false).exact_size(210.0).show(ui, |ui| {
            ui.add_space(10.0);
            for (p, n) in PAGES {
                if ui.add_enabled(!busy, egui::Button::new(RichText::new(n).size(16.0)).selected(self.page == p).frame_when_inactive(false).min_size(egui::vec2(190.0, 34.0))).clicked() {
                    self.page = p;
                    self.message = None;
                    self.filter.clear();
                }
            }
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                ui.add_space(8.0);
                if let Some((n, _, i)) = &self.card {
                    ui.label(RichText::new(format!("{n}\n{}", match i.kind { Kind::Glyphex => format!("GlyphexOS {}", i.version), Kind::Stock => "Original software".into(), Kind::Other => "Other card".into() })).weak());
                }
            });
        });
        egui::Panel::bottom("message").show(ui, |ui| {
            ui.add_space(4.0);
            if let Some(t) = &self.task {
                use std::sync::atomic::Ordering::Relaxed;
                let (d, n) = (t.job.done.load(Relaxed), t.job.total.load(Relaxed));
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(&t.title).strong());
                    ui.add(egui::Label::new(t.job.text.lock().unwrap().clone()).truncate());
                });
                ui.horizontal(|ui| {
                    if n > 1 {
                        ui.add(egui::ProgressBar::new(d as f32 / n as f32).desired_width(ui.available_width() - 90.0).show_percentage());
                    }
                    if ui.button("Stop").clicked() {
                        t.job.stop.store(true, Relaxed)
                    }
                });
            } else if let Some((m, ok)) = &self.message {
                ui.colored_label(if *ok { GREEN } else { RED }, m);
            } else {
                ui.label(" ");
            }
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_enabled_ui(!busy && self.ask.is_none(), |ui| {
                ui.add_space(6.0);
                match self.page {
                    Page::Card => self.page_card(ui),
                    Page::Backup => self.page_backup(ui),
                    Page::Install => self.page_install(ui),
                    Page::Books => self.page_books(ui),
                    Page::Files => self.page_files(ui),
                    Page::Settings => self.page_settings(ui),
                    Page::Locked => self.page_locked(ui),
                    Page::Repair => self.page_repair(ui),
                    Page::About => self.page_about(ui),
                }
            });
        });
        if let Some(a) = self.ask.take() {
            let mut keep = true;
            let mut yes = false;
            let mut a = a;
            egui::Modal::new(egui::Id::unique("ask")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20.0)).show(&ctx, |ui| {
                ui.set_width(430.0);
                let (title, ok, danger) = match &a {
                    Ask::Yes { title, ok, danger, .. } => (title.clone(), ok.clone(), *danger),
                    Ask::Line { title, .. } => (title.clone(), "OK".into(), false),
                };
                ui.label(RichText::new(title).size(19.0).strong());
                let mut enter = false;
                match &mut a {
                    Ask::Yes { text, .. } => {
                        ui.label(text.as_str());
                    }
                    Ask::Line { value, .. } => {
                        let r = ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
                        enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if !r.has_focus() && !enter {
                            r.request_focus()
                        }
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let t = RichText::new(ok).strong();
                    if ui.button(if danger { t.color(RED) } else { t }).clicked() || enter {
                        yes = true
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false
                    }
                });
            });
            if yes {
                self.message = None;
                match a {
                    Ask::Yes { then, .. } => then(self),
                    Ask::Line { value, then, .. } => {
                        if !value.trim().is_empty() {
                            then(self, value)
                        }
                    }
                }
            } else if keep {
                self.ask = Some(a)
            }
        }
    }
}
