#!/usr/bin/env bash
# Construit l'image disque d'installation macOS de l'IHM : dist/NetDiskMonitor-<version>.dmg
#
# Usage : ./macos/creer_dmg.sh
#
# L'image contient NetDiskMonitor.app (universelle : Apple Silicon et Intel), un raccourci
# vers le dossier Applications (installation par glisser-déposer) et un fichier LISEZMOI.
# L'application est construite par macos/creer_app_mac.sh --universel ; sa configuration
# embarquée ne contient pas les identifiants Telegram.

set -euo pipefail

NOM_APP="NetDiskMonitor"
RACINE="$(cd "$(dirname "$0")/.." && pwd)"
DOSSIER_SORTIE="$RACINE/dist"

case "${1:-}" in
    "") ;;
    -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "Argument inconnu : $1" >&2; exit 1 ;;
esac

cd "$RACINE"
"$RACINE/macos/creer_app_mac.sh" --universel

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
VERSION="${VERSION:-0.1.0}"
DMG="$DOSSIER_SORTIE/$NOM_APP-$VERSION.dmg"

echo "==> Préparation du contenu de l'image disque…"
CONTENU="$(mktemp -d)"
trap 'rm -rf "$CONTENU"' EXIT
cp -R "$DOSSIER_SORTIE/$NOM_APP.app" "$CONTENU/"
ln -s /Applications "$CONTENU/Applications"
cat > "$CONTENU/LISEZMOI.txt" <<'TEXTE'
NetDiskMonitor : interface de surveillance (IHM)
================================================

Installation
------------
Glissez NetDiskMonitor.app sur le dossier Applications, puis éjectez l'image disque.

Premier lancement
-----------------
L'application n'est pas signée par un développeur identifié Apple. Au premier
lancement, faites un clic droit (ou Ctrl+clic) sur l'application dans
Applications, choisissez « Ouvrir », puis confirmez. Si macOS indique que
l'application est endommagée, exécutez dans le Terminal :

    xattr -dr com.apple.quarantine /Applications/NetDiskMonitor.app

Connexion aux moteurs
---------------------
Cette application est l'IHM seule : elle se connecte à un ou plusieurs moteurs
NetDiskMonitor (sur ce Mac ou un Raspberry Pi). Ajoutez-les avec le bouton
« ＋ Ajouter un moteur » (adresse IP, port 7878 par défaut). Un moteur distant
doit écouter sur le réseau : adresse_ecoute_moteur = "0.0.0.0:7878" dans son
config.toml.

Configuration de l'IHM :
    ~/Library/Application Support/NetDiskMonitor/config.toml
TEXTE

echo "==> Création de $DMG"
rm -f "$DMG"
hdiutil create -volname "$NOM_APP $VERSION" -srcfolder "$CONTENU" \
    -fs HFS+ -format UDZO -ov "$DMG" >/dev/null
hdiutil verify "$DMG" >/dev/null

echo
echo "Image disque prête : $DMG"
