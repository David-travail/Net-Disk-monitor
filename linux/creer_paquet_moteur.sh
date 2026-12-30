#!/usr/bin/env bash
# Compile le moteur pour Linux depuis un Mac et le range dans dist/ avec son script de
# lancement : dist/netdiskmonitor-moteur-linux-<arch>.tar.gz
#
# Usage : ./linux/creer_paquet_moteur.sh [arm64|x86_64]   (arm64 par défaut : Raspberry Pi)
#
# Compilation croisée avec cargo-zigbuild (installation unique : brew install zig,
# cargo install cargo-zigbuild). glibc 2.36 minimum (Raspberry Pi OS Bookworm, Debian 12).
#
# L'archive contient le dossier netdiskmonitor/ : engine, moteur.sh, config.example.toml et
# LISEZMOI.txt. Elle ne contient pas de config.toml : extraire l'archive par-dessus une
# installation existante conserve donc la configuration et les identifiants Telegram.

set -euo pipefail

RACINE="$(cd "$(dirname "$0")/.." && pwd)"
DOSSIER_SORTIE="$RACINE/dist"
GLIBC="2.36"

ARCH="${1:-arm64}"
case "$ARCH" in
    arm64|aarch64) ARCH="arm64"; CIBLE="aarch64-unknown-linux-gnu" ;;
    x86_64|amd64) ARCH="x86_64"; CIBLE="x86_64-unknown-linux-gnu" ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "Architecture inconnue : $ARCH (arm64 ou x86_64)" >&2; exit 1 ;;
esac

for outil in zig cargo-zigbuild; do
    if ! command -v "$outil" >/dev/null; then
        echo "Outil manquant : $outil (brew install zig ; cargo install cargo-zigbuild)" >&2
        exit 1
    fi
done

cd "$RACINE"
rustup target add "$CIBLE" >/dev/null

echo "==> Compilation du moteur pour Linux $ARCH (glibc $GLIBC)…"
cargo zigbuild --release -p engine --target "$CIBLE.$GLIBC"

NOM="netdiskmonitor-moteur-linux-$ARCH"
ARCHIVE="$DOSSIER_SORTIE/$NOM.tar.gz"
DOSSIER="$DOSSIER_SORTIE/$NOM/netdiskmonitor"

echo "==> Création de $ARCHIVE"
rm -rf "$DOSSIER_SORTIE/$NOM" "$ARCHIVE"
mkdir -p "$DOSSIER"
cp "target/$CIBLE/release/engine" "$DOSSIER/engine"
cp moteur.sh config.example.toml "$DOSSIER/"
chmod 755 "$DOSSIER/engine" "$DOSSIER/moteur.sh"
cat > "$DOSSIER/LISEZMOI.txt" <<'TEXTE'
Moteur NetDiskMonitor pour Linux
================================

Installation (première fois)
----------------------------
    tar -xzf netdiskmonitor-moteur-linux-*.tar.gz -C ~
    cd ~/netdiskmonitor
    cp config.example.toml config.toml     # puis renseigner Telegram si besoin

Pour être joignable par une IHM d'une autre machine, dans config.toml :
    adresse_ecoute_moteur = "0.0.0.0:7878"

Mise à jour
-----------
    ~/netdiskmonitor/moteur.sh stop
    tar -xzf netdiskmonitor-moteur-linux-*.tar.gz -C ~   # config.toml est conservé
    ~/netdiskmonitor/moteur.sh start

Utilisation
-----------
    ./moteur.sh start | stop | restart | status | logs

Le moteur lit config.toml dans son dossier ; s'il est absent, il le crée avec les
valeurs par défaut. sudo n'est pas nécessaire sous Linux.
TEXTE

# Archive sans métadonnées macOS (fichiers ._*), propriétaire neutre.
COPYFILE_DISABLE=1 tar -czf "$ARCHIVE" --uid 0 --gid 0 \
    -C "$DOSSIER_SORTIE/$NOM" netdiskmonitor
rm -rf "$DOSSIER_SORTIE/$NOM"

echo
echo "Paquet prêt : $ARCHIVE"
file "target/$CIBLE/release/engine"
