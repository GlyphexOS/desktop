# GlyphexOS Desktop

Looks after the SD card of a Kobo Clara HD that runs
[GlyphexOS](https://github.com/GlyphexOS/GlyphexOS), from Windows, macOS or
Linux. You take the microSD card out of the reader, put it into a card reader
on your computer, and this program does the rest.

![The books page](docs/books.png)

**What it does**

* **Back up** the whole card into one `.zip`, the original Kobo card first of
  all, and put a backup back on a card. That is also the way back to the
  original software. What was written is read again and compared.
* **Install** GlyphexOS on the card or on another one. The system comes from
  GitHub. The parts that belong to your own reader (boot loader, calibration,
  screen waveform, Wi-Fi firmware) come from your card or your backup.
* **Update or repair** a card that does not start any more, and keep books,
  apps and settings.
* **Books**: add, rename, move and delete them, make folders (they become
  series), and sort them into the categories of the library on the reader.
* **Settings**: language, home screen, reading app, and the settings file
  itself.
* **Over Wi-Fi, no card reader**: connect to the reader's FTP server (its
  address is in Settings > Wi-Fi & FTP). Books, all files, logs and settings
  work as with the card; settings are changed in the running reader at once.
  Changing settings this way needs a password on the reader's FTP server, which
  the program can set the first time. It can remember the password (in a file
  only your user account can read).
* **Organize books** on the reader or in a folder on your computer: names from
  the books' own information, `Title - Author (Year).epub`, series in their
  folder as `01 - Title - Author (Year).epub`. Titles in any language stay as
  they are; you see every new name before anything is renamed.
* **Encrypted homes**: open one with its PIN, password or recovery key and copy
  the files out.
* **When something is broken**: read and save the logs, go back to the built-in
  home screen, set all apps aside, reset the settings, take a forgotten PIN
  away (only where the home is not encrypted), drop a stuck update.

## Made with AI

Most of this was written with Claude by Anthropic, and largely for personal
use: I needed it for my own reader. If you have a problem with AI, simply don't
use it.

Be careful with it, too. It writes to whole disks. It only shows removable ones
between 2 and 256 GB and never the one your computer runs from, but look twice
at what you choose, and **make a backup of the original card before anything
else**. Without one there is no way back. So far the backup, install, update,
file and decryption parts have been tested on card images, not on every
computer and card reader there is.

## Getting it

Downloads are on the [releases page](https://github.com/GlyphexOS/desktop/releases).

* **Windows**: start the `.exe`. Windows warns about an unknown program
  (*More info*, then *Run anyway*) and asks for administrator rights, which
  writing to a whole disk needs.
* **macOS** (Intel and Apple Silicon): unpack and open it. It is not signed by Apple, so the first time you
  have to allow it under *System Settings, Privacy & Security*.
* **Linux**: the `.AppImage` runs on most systems as it is: make it
  executable (`chmod +x glyphexos-desktop-linux-x86_64.AppImage`, or in the
  file's properties) and start it. The `.tar.gz` has the bare program. It asks
  for your password through polkit (`pkexec`) when it opens a card.

## First steps

1. Switch the reader off, open the case (it is only clipped) and take out the card.
2. *Card*: choose it and press *Open*.
3. *Back up and restore*: back it up. Keep that file.
4. *Install or update*: look up the newest version and install.
5. Card back in, switch on.

## Building it

```bash
cargo build --release
cargo test --release
```

A current stable Rust is all it needs. The file system code (ext2, written for
this so that Windows and macOS can use the card) is in `src/ext2.rs`, the
encrypted homes are in `src/crypt.rs`, and everything that touches a whole card
is in `src/card.rs`, the reader over Wi-Fi in `src/ftp.rs` and `src/store.rs`,
the book names in `src/organize.rs`. There are a few commands for scripts, see
`glyphexos-desktop help`. `tools/appimage.sh` packs a release build as an
AppImage.

GNU GPL v3. Not affiliated with Rakuten Kobo. At your own risk.
