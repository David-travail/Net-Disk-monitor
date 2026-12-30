#!/usr/bin/env bash
# Construit l'application macOS « NetDiskMonitor.app » qui lance l'IHM d'un double-clic.
#
# Usage : ./macos/creer_app_mac.sh [--installer] [--universel]
#   --installer : copie aussi l'application dans ~/Applications (visible dans le Launchpad).
#   --universel : exécutable pour Mac Apple Silicon et Intel (compilation plus longue).
#
# L'application est créée dans dist/NetDiskMonitor.app. Elle contient l'exécutable `NetDisk-ui`
# compilé en mode release et une copie de config.toml utilisée au premier lancement
# (identifiants Telegram vidés : l'IHM n'en a pas besoin, l'application peut être partagée).
# Au premier lancement, cette configuration est copiée dans
#   ~/Library/Application Support/NetDiskMonitor/config.toml
# C'est ce fichier que l'IHM lit ensuite : modifiez-le (adresse_moteur, taille de la
# fenêtre…) sans avoir à reconstruire l'application.
#
# L'application ne lance que l'IHM : le moteur doit tourner par ailleurs
# (sous macOS : `sudo cargo run -p engine`, ou sur le Raspberry Pi).

set -euo pipefail

NOM_APP="NetDiskMonitor"
IDENTIFIANT="fr.netdiskmonitor.netdisk-ui"
RACINE="$(cd "$(dirname "$0")/.." && pwd)"
DOSSIER_SORTIE="$RACINE/dist"
APP="$DOSSIER_SORTIE/$NOM_APP.app"

INSTALLER=0
UNIVERSEL=0
for argument in "$@"; do
    case "$argument" in
        --installer) INSTALLER=1 ;;
        --universel) UNIVERSEL=1 ;;
        -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
        *) echo "Argument inconnu : $argument" >&2; exit 1 ;;
    esac
done

cd "$RACINE"

if [ "$UNIVERSEL" -eq 1 ]; then
    echo "==> Compilation de l'IHM (release, Apple Silicon + Intel)…"
    rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
    cargo build --release -p NetDisk-ui --target aarch64-apple-darwin
    cargo build --release -p NetDisk-ui --target x86_64-apple-darwin
    EXECUTABLE_IHM="target/universal-apple-darwin/release/NetDisk-ui"
    mkdir -p "$(dirname "$EXECUTABLE_IHM")"
    lipo -create -output "$EXECUTABLE_IHM" \
        target/aarch64-apple-darwin/release/NetDisk-ui \
        target/x86_64-apple-darwin/release/NetDisk-ui
else
    echo "==> Compilation de l'IHM (release)…"
    cargo build --release -p NetDisk-ui
    EXECUTABLE_IHM="target/release/NetDisk-ui"
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
VERSION="${VERSION:-0.1.0}"

echo "==> Création de $APP"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$EXECUTABLE_IHM" "$APP/Contents/MacOS/NetDisk-ui"

# Configuration par défaut embarquée : config.toml du projet s'il existe, sinon l'exemple.
# Les identifiants Telegram sont vidés : seul le moteur les utilise.
CONFIG_SOURCE=config.example.toml
[ -f config.toml ] && CONFIG_SOURCE=config.toml
sed -e 's/^\([[:space:]]*jeton_bot_telegram[[:space:]]*=\).*/\1 ""/' \
    -e 's/^\([[:space:]]*identifiant_chat_telegram[[:space:]]*=\).*/\1 ""/' \
    "$CONFIG_SOURCE" > "$APP/Contents/Resources/config.toml"

# Lanceur : se place dans le dossier de configuration de l'utilisateur (l'IHM lit
# config.toml dans le dossier courant), puis remplace son processus par l'IHM.
cat > "$APP/Contents/MacOS/$NOM_APP" <<'LANCEUR'
#!/bin/bash
CONTENTS="$(cd "$(dirname "$0")/.." && pwd)"
DOSSIER_CONFIG="$HOME/Library/Application Support/NetDiskMonitor"
mkdir -p "$DOSSIER_CONFIG"
if [ ! -f "$DOSSIER_CONFIG/config.toml" ]; then
    cp "$CONTENTS/Resources/config.toml" "$DOSSIER_CONFIG/config.toml"
fi
cd "$DOSSIER_CONFIG" || exit 1
exec "$CONTENTS/MacOS/NetDisk-ui" "$@"
LANCEUR
chmod +x "$APP/Contents/MacOS/$NOM_APP"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>$NOM_APP</string>
    <key>CFBundleDisplayName</key>
    <string>$NOM_APP</string>
    <key>CFBundleIdentifier</key>
    <string>$IDENTIFIANT</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleExecutable</key>
    <string>$NOM_APP</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
</dict>
</plist>
PLIST

echo "==> Génération de l'icône…"
TEMPORAIRE="$(mktemp -d)"
trap 'rm -rf "$TEMPORAIRE"' EXIT
if swift "$RACINE/macos/icone.swift" "$TEMPORAIRE/icone.png" >/dev/null 2>&1; then
    JEU="$TEMPORAIRE/AppIcon.iconset"
    mkdir -p "$JEU"
    for taille in 16 32 128 256 512; do
        sips -z "$taille" "$taille" "$TEMPORAIRE/icone.png" --out "$JEU/icon_${taille}x${taille}.png" >/dev/null
        double=$((taille * 2))
        sips -z "$double" "$double" "$TEMPORAIRE/icone.png" --out "$JEU/icon_${taille}x${taille}@2x.png" >/dev/null
    done
    iconutil -c icns "$JEU" -o "$APP/Contents/Resources/AppIcon.icns"
else
    echo "    (icône non générée : l'application utilisera l'icône par défaut)"
fi

# Signature locale « ad hoc » : évite que macOS considère le bundle comme endommagé.
codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
touch "$APP"

if [ "$INSTALLER" -eq 1 ]; then
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/$NOM_APP.app"
    cp -R "$APP" "$HOME/Applications/"
    echo "==> Installée dans ~/Applications/$NOM_APP.app"
fi

echo
echo "Application prête : $APP"
echo "Lancez-la d'un double-clic (ou : open \"$APP\")."
echo "Configuration de l'IHM : ~/Library/Application Support/NetDiskMonitor/config.toml"
