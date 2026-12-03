#!/bin/sh
# Builds a Linux AppDir (and AppImage if appimagetool is on PATH) from dist/linux/client/ (F266).
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
SRC="$ROOT/dist/linux/client"
APPDIR="$ROOT/dist/linux/m-s-ven.AppDir"

if [ ! -x "$SRC/msv" ]; then
    echo "Run 'make linux' first to build dist/linux/client/." >&2
    exit 1
fi

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/lib/msv" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps"

cp -a "$SRC/." "$APPDIR/usr/lib/msv/"
cp "$ROOT/packaging/linux/org.msven.msv.desktop" "$APPDIR/org.msven.msv.desktop"
cp "$ROOT/packaging/linux/org.msven.msv.desktop" "$APPDIR/usr/share/applications/org.msven.msv.desktop"
cp "$ROOT/app/assets/launcher.png" "$APPDIR/org.msven.msv.png"
cp "$ROOT/app/assets/launcher.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/org.msven.msv.png"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE=$(dirname -- "$(readlink -f -- "$0")")
exec "$HERE/usr/lib/msv/msv" "$@"
EOF
chmod +x "$APPDIR/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
    ARCH=$(uname -m) appimagetool "$APPDIR" "$ROOT/dist/linux/m-s-ven-$(uname -m).AppImage"
else
    echo "Staged AppDir at $APPDIR (install appimagetool to produce a .AppImage)."
fi
