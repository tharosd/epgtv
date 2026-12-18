#!/usr/bin/env bash
# Construit le fichier d'installation de Guide TV pour le système courant :
#   - macOS : dist/GuideTV-<version>-macos-universal.dmg (Apple Silicon + Intel)
#   - Linux : dist/GuideTV-<version>-<arch>.AppImage
# Pour Windows, utiliser scripts/build.ps1.
#
# Usage : ./scripts/build.sh            (depuis n'importe quel dossier)
# Version : celle de Cargo.toml, suivie du commit court si HEAD n'est pas un tag vX.Y.Z.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

say() { printf '\n==> %s\n' "$*"; }
die() { printf 'Erreur : %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || die "« $1 » est introuvable. $2"; }

need cargo "Installer Rust : https://rustup.rs"

# --- Version -----------------------------------------------------------------
VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
if TAG="$(git describe --tags --exact-match --match 'v*' 2>/dev/null)"; then
  VERSION="${TAG#v}"
elif SHA="$(git rev-parse --short=7 HEAD 2>/dev/null)"; then
  VERSION="${VERSION}-${SHA}"
fi
mkdir -p dist
echo "Version : ${VERSION}"

# --- macOS -------------------------------------------------------------------
build_macos() {
  need rustup "Installer Rust avec rustup (https://rustup.rs) pour le build universel."
  export MACOSX_DEPLOYMENT_TARGET="11.0"
  local work="target/package-macos"
  local app="$work/Guide TV.app"
  local dmg="dist/GuideTV-${VERSION}-macos-universal.dmg"

  say "Cibles Rust (Apple Silicon + Intel)"
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  # Un cargo/rustc hors rustup (Homebrew…) placé avant dans le PATH ne verrait
  # pas ces cibles : on prend ceux de la toolchain rustup.
  PATH="$(dirname "$(rustup which cargo)"):$PATH"
  export PATH

  say "Compilation"
  cargo build --release --locked --target aarch64-apple-darwin
  cargo build --release --locked --target x86_64-apple-darwin

  rm -rf "$work"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  lipo -create -output "$app/Contents/MacOS/epgtv" \
    target/aarch64-apple-darwin/release/epgtv \
    target/x86_64-apple-darwin/release/epgtv
  lipo -info "$app/Contents/MacOS/epgtv"

  say "Paquet .app"
  local iconset="$work/epgtv.iconset"
  mkdir -p "$iconset"
  for s in 16 32 128 256 512; do
    sips -z $s $s assets/icon.png --out "$iconset/icon_${s}x${s}.png" >/dev/null
    sips -z $((s*2)) $((s*2)) assets/icon.png --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset" -o "$app/Contents/Resources/epgtv.icns"

  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Guide TV</string>
  <key>CFBundleDisplayName</key><string>Guide TV</string>
  <key>CFBundleIdentifier</key><string>fr.epgtv.guidetv</string>
  <key>CFBundleExecutable</key><string>epgtv</string>
  <key>CFBundleIconFile</key><string>epgtv</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>${MACOSX_DEPLOYMENT_TARGET}</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
</dict>
</plist>
EOF
  plutil -lint "$app/Contents/Info.plist"

  # Signature « ad hoc » (sans compte développeur) : nécessaire sur Apple Silicon.
  codesign --force --deep --sign - "$app"

  say "Image disque .dmg"
  local stage="$work/dmg"
  mkdir -p "$stage"
  cp -R "$app" "$stage/"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "Guide TV" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
  OUT="$dmg"
}

# --- Linux -------------------------------------------------------------------
build_linux() {
  local arch
  arch="$(uname -m)"
  case "$arch" in
    x86_64|aarch64) ;;
    arm64) arch=aarch64 ;;
    *) die "architecture non prise en charge : $arch" ;;
  esac
  local work="target/package-linux"
  local appdir="$work/AppDir"
  local tool="target/tools/appimagetool-${arch}.AppImage"
  local image="dist/GuideTV-${VERSION}-${arch}.AppImage"

  say "Compilation"
  cargo build --release --locked \
    || die "compilation échouée. Sur Debian/Ubuntu, il faut : sudo apt-get install libxkbcommon-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libwayland-dev libgl1-mesa-dev"

  say "Dossier AppDir"
  rm -rf "$work"
  mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
           "$appdir/usr/share/icons/hicolor/1024x1024/apps"
  install -m755 target/release/epgtv "$appdir/usr/bin/epgtv"
  install -m644 packaging/linux/epgtv.desktop "$appdir/usr/share/applications/epgtv.desktop"
  install -m644 packaging/linux/epgtv.desktop "$appdir/epgtv.desktop"
  install -m644 assets/icon.png "$appdir/usr/share/icons/hicolor/1024x1024/apps/epgtv.png"
  install -m644 assets/icon.png "$appdir/epgtv.png"
  ln -sf epgtv.png "$appdir/.DirIcon"
  cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/epgtv" "$@"
EOF
  chmod +x "$appdir/AppRun"
  if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$appdir/epgtv.desktop"
  fi

  if [ ! -x "$tool" ]; then
    say "Téléchargement d'appimagetool"
    mkdir -p "$(dirname "$tool")"
    local url="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${arch}.AppImage"
    if command -v curl >/dev/null 2>&1; then curl -fsSL -o "$tool" "$url"
    else need wget "Installer curl ou wget."; wget -q -O "$tool" "$url"; fi
    chmod +x "$tool"
  fi

  say "AppImage"
  ARCH="$arch" "$tool" --appimage-extract-and-run "$appdir" "$image"
  OUT="$image"
}

case "$(uname -s)" in
  Darwin) build_macos ;;
  Linux)  build_linux ;;
  *) die "système non pris en charge par ce script (pour Windows : scripts/build.ps1)" ;;
esac

say "Terminé : $ROOT/$OUT"
