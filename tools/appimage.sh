#!/bin/sh
# Pack the Linux build as an AppImage: one file that runs on most Linux
# systems (glibc 2.35 or newer, as on Ubuntu 22.04), no unpacking.
#   tools/appimage.sh [TARGET-DIR] [OUTPUT]
# TARGET-DIR: where cargo put the release build (default target/release).
# appimagetool is downloaded once into target/ (or set APPIMAGETOOL).
set -e
cd "$(dirname "$0")/.."
BIN=${1:-target/release}/glyphexos-desktop
ARCH=$(uname -m)
OUT=${2:-glyphexos-desktop-linux-$ARCH.AppImage}
[ -x "$BIN" ] || { echo "build it first: cargo build --release"; exit 1; }
TOOL=${APPIMAGETOOL:-target/appimagetool-$ARCH.AppImage}
if [ ! -x "$TOOL" ]; then
  curl -fsSL -o "$TOOL" "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage"
  chmod +x "$TOOL"
fi
D=target/AppDir
rm -rf "$D"
mkdir -p "$D/usr/bin" "$D/usr/share/applications" "$D/usr/share/icons/hicolor/256x256/apps"
cp "$BIN" "$D/usr/bin/"
cp assets/glyphexos-desktop.desktop "$D/" && cp assets/glyphexos-desktop.desktop "$D/usr/share/applications/"
cp assets/glyphexos-desktop.png "$D/" && cp assets/glyphexos-desktop.png "$D/usr/share/icons/hicolor/256x256/apps/"
cat > "$D/AppRun" <<'RUN'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
# for writing a whole card the program starts itself again through pkexec:
# it does that with $APPIMAGE (src/dev.rs), the file the user started
exec "$HERE/usr/bin/glyphexos-desktop" "$@"
RUN
chmod +x "$D/AppRun"
ARCH=$ARCH "$TOOL" --appimage-extract-and-run "$D" "$OUT"
echo "$OUT"
