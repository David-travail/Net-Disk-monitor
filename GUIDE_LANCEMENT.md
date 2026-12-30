# Lancer NetDiskMonitor

## Prérequis

- Rust et Cargo installés.
- Un terminal ouvert à la racine du projet, dans le dossier contenant `Cargo.toml`.

Les commandes ci-dessous fonctionnent dans PowerShell, Windows Terminal et les terminaux Linux/macOS.

## Régler les paramètres

Le fichier `config.toml` à la racine du projet (non versionné, car il contient le jeton Telegram : créez-le en copiant `config.example.toml`) centralise les paramètres du moteur et de l'IHM :

```toml
# Surveillance disque.
activer_surveillance_disque = true
intervalle_scrutation_disque_secondes = 60
seuil_alerte_disque_pourcentage = 85.0
alerte_seuil_disque_telegram = true

# Telegram : laissez les deux champs vides pour desactiver les notifications.
jeton_bot_telegram = ""
identifiant_chat_telegram = ""
delai_http_telegram_secondes = 10

# Surveillance reseau local.
activer_surveillance_reseau = true
intervalle_scrutation_reseau_secondes = 30
alerte_nouvel_appareil_telegram = true
scans_manques_avant_deconnexion = 2

# Fichiers affiches lors d'une analyse.
taille_min_fichier_volumineux_mio = 100
nombre_max_fichiers_volumineux = 100

# Adresse d'ecoute du moteur et adresse utilisee par l'IHM.
adresse_ecoute_moteur = "127.0.0.1:7878"
adresse_moteur = "127.0.0.1:7878"

# IHM : intervalle de rafraichissement et dimensions de la fenetre (pixels).
intervalle_actualisation_ihm_secondes = 3
largeur_fenetre_ihm = 900.0
hauteur_fenetre_ihm = 760.0
largeur_min_fenetre_ihm = 680.0
hauteur_min_fenetre_ihm = 520.0
```

Les intervalles et délais sont exprimés en secondes et doivent être supérieurs à zéro. Le seuil doit être compris entre 0 et 100. La taille minimale des fichiers est exprimée en Mio ; le nombre de résultats est limité à 10 000. Telegram est désactivé si les deux identifiants sont vides ; renseignez-les ensemble pour activer les alertes. Avec `alerte_nouvel_appareil_telegram = true`, un message Telegram est aussi envoyé quand un appareil jamais vu depuis le démarrage du moteur apparaît sur le réseau (les appareils présents au premier scan ne déclenchent pas d'alerte). Le moteur et l'IHM lisent `config.toml` au démarrage : redémarrez les programmes concernés après une modification. Si le fichier est absent, le moteur le crée avec toutes les valeurs par défaut.

Par défaut, le moteur n'écoute que sur `127.0.0.1`. Pour connecter une IHM depuis une autre machine, configurez l'adresse d'écoute du moteur sur une interface réseau appropriée et ajoutez son adresse dans l'IHM (voir « Connecter l'IHM à un ou plusieurs moteurs »). L'interface TCP ne fournit pas d'authentification ; ne l'exposez pas à un réseau non fiable.

## Lancer le serveur seul

Dans un terminal, à la racine du projet :

```powershell
cargo run -p engine
```

Le moteur démarre les surveillances activées et écoute à l'adresse définie par `adresse_ecoute_moteur`. Laissez ce terminal ouvert pour que le moteur continue de fonctionner.

À chaque cycle de surveillance réseau, le moteur balaye les réseaux locaux de la machine (interfaces physiques uniquement : un VPN actif est ignoré), puis lit la table ARP. Sous macOS, les entrées ARP expirées, conservées jusqu'à 20 minutes par le système, sont écartées : un appareil parti n'est plus compté. Un appareil est déclaré déconnecté après `scans_manques_avant_deconnexion` scans sans réponse, soit environ ce nombre multiplié par `intervalle_scrutation_reseau_secondes` (1 minute avec les valeurs par défaut).

Le moteur affiche un message horodaté dans la console à chaque cycle. Les événements de présence, connexion et déconnexion sont également horodatés dans la console et dans `network_events.log`. Ce fichier ne contient que les événements du jour : au démarrage du moteur et à minuit, le journal d'un jour précédent est archivé en `network_events_AAAA-MM-JJ.log`, et les archives plus anciennes que `duree_conservation_journaux_jours` (10 par défaut) sont supprimées.

Pour arrêter le moteur, faites `Ctrl+C` dans ce terminal.

## Lancer le serveur puis le client UI

1. Dans un premier terminal, démarrez le moteur :

   ```powershell
   cargo run -p engine
   ```

2. Ouvrez un second terminal à la racine du projet et lancez le client :

   ```powershell
   cargo run -p NetDisk-ui
   ```

Le client ouvre une fenêtre graphique qui affiche l'occupation des disques et les appareils présents dans la table ARP. Dans le bloc « Fichiers volumineux », cochez le ou les disques à analyser (boutons « Tous » / « Aucun » pour aller plus vite), puis lancez l'analyse : elle recherche les fichiers selon `taille_min_fichier_volumineux_mio` (au maximum `nombre_max_fichiers_volumineux` résultats). Un disque est analysé sans descendre dans les autres disques montés à l'intérieur (par exemple une clé USB sous `/Volumes`), qui ne sont analysés que s'ils sont cochés. Pour cibler des dossiers précis, choisissez « Par répertoire », puis « Ajouter… » : une fenêtre parcourt les répertoires **de la machine du moteur** (bouton « + » ou « Ajouter ce répertoire », saisie directe d'un chemin absolu possible), et la fenêtre reste ouverte pour en ajouter plusieurs. L'analyse par répertoire n'applique pas `taille_min_fichier_volumineux_mio` : tous les fichiers sont pris en compte et seuls les `nombre_max_fichiers_volumineux` plus volumineux sont affichés ; les disques montés à l'intérieur d'un répertoire choisi sont parcourus. La liste des répertoires choisis n'est pas conservée après la fermeture de l'IHM. Lorsqu'un disque dépasse le seuil d'alerte, seuls les disques concernés sont analysés automatiquement ; sélectionnez ensuite les fichiers à supprimer et confirmez l'action. Le bouton « Effacer la liste » masque les résultats (sans supprimer aucun fichier) pour repartir de zéro avant une nouvelle analyse. Le nom des appareils est découvert automatiquement : le moteur interroge chaque appareil en mDNS (Bonjour/Avahi : Mac, iPhone, imprimantes, box, Linux…), puis par DNS inverse. Les appareils qui ne répondent à aucune des deux méthodes (certaines caméras, prises connectées…) restent sans nom : cliquez sur ✏ (ou double-cliquez sur le nom) pour leur en donner un. Ce nom personnalisé est associé à l'adresse MAC, enregistré par le moteur dans `noms_appareils.toml` et utilisé dans l'IHM, la console, `network_events.log` et les alertes Telegram. Une adresse MAC « privée » (aléatoire, fréquente sur les téléphones) est signalée au survol : si l'appareil en change, le nom ne le suit pas.

La machine sur laquelle tourne le moteur apparaît en tête de la liste avec l'état « cette machine » ; elle n'est jamais signalée comme connectée ou déconnectée. Sous macOS, sa vraie adresse MAC n'est lisible que dans la table ARP : si elle reste vide (« — »), lancez le moteur avec `sudo`. **Sous macOS, le moteur doit être lancé avec `sudo`** (`sudo cargo run -p engine` ou `sudo ./engine`) : sans les droits administrateur, la table ARP lue est vide, aucun appareil n'est détecté et aucune notification de connexion/déconnexion n'est envoyée. Le moteur le signale alors par un avertissement dans sa console et dans le bloc « Appareils du réseau local » de l'IHM. Sous Linux (Raspberry Pi), `sudo` n'est pas nécessaire.

La section « Appareils du réseau local » indique pour chaque appareil s'il est connecté ou s'il ne répond plus depuis un ou plusieurs scans ; la section « Mouvements récents » liste les dernières connexions et déconnexions, la plus récente en premier. Les cases « Surveillance disque » et « Surveillance réseau » de l'en-tête activent ou désactivent ces tâches à chaud ; ce choix est enregistré dans le `config.toml` du moteur (réglages `activer_surveillance_disque` et `activer_surveillance_reseau`, commentaires conservés), il est donc conservé au redémarrage. Les blocs d'une surveillance désactivée sont masqués : sans surveillance disque, le bloc « Occupation des disques » disparaît (le bloc « Fichiers volumineux » reste disponible pour une analyse manuelle) ; sans surveillance réseau, les blocs « Appareils du réseau local » et « Mouvements récents » disparaissent et les blocs restants occupent toute la largeur. Le menu « Alertes Telegram » de l'en-tête permet de cocher les événements qui envoient un message Telegram (seuil d'occupation disque, nouvel appareil, connexion/déconnexion, démarrage/arrêt) ; ce choix est appliqué immédiatement et enregistré dans le `config.toml` du moteur (réglages `alerte_*_telegram`, commentaires conservés), il est donc conservé au redémarrage. Les données de statut sont actualisées selon `intervalle_actualisation_ihm_secondes`. Si le moteur ne répond pas, un message d'erreur s'affiche dans la fenêtre et le client continue de réessayer.

Le pied de la fenêtre affiche la charge CPU (en pourcentage de la capacité totale de la machine, tous cœurs confondus) et la mémoire consommées par le processus moteur lui-même, mesurées toutes les 5 secondes.

Les messages Telegram du moteur passent par une file d'envoi : ils partent un par un, dans l'ordre des événements. Si un envoi échoue (réseau coupé, DNS, délai dépassé, limite de débit Telegram), il est réessayé après 5 s, 10 s, 20 s… puis toutes les 5 minutes, pendant 6 heures au plus ; un message envoyé avec plus d'une minute de retard indique l'heure réelle de l'événement. Les échecs et nouveaux essais sont affichés dans la console du moteur. À l'arrêt, le moteur attend jusqu'à 30 secondes que les messages en attente soient envoyés.

Avec la case « Démarrage / arrêt » (`alerte_demarrage_arret_telegram = true`), le moteur envoie un message à son démarrage et à son arrêt (`Ctrl+C`), ainsi qu'à la connexion et à la déconnexion de chaque IHM. C'est le moteur qui détecte les IHM : une IHM est « connectée » à sa première demande d'état, « fermée » quand on ferme sa fenêtre, et « déconnectée » si elle ne donne plus de nouvelles pendant trois intervalles d'actualisation plus 10 secondes (fermeture brutale, réseau coupé). L'IHM n'a donc pas besoin des identifiants Telegram. Fermer le terminal du moteur au lieu de faire `Ctrl+C` l'arrête sans message.

Le client peut être démarré même si le serveur n'est pas encore lancé : la fenêtre indique l'erreur de connexion et réessaie automatiquement. Arrêtez le moteur avec `Ctrl+C` dans le premier terminal et fermez la fenêtre du client normalement.

## macOS : lancer l'IHM d'un double-clic

Le script `macos/creer_app_mac.sh` construit une application `NetDiskMonitor.app` qui ouvre l'IHM sans terminal :

```bash
./macos/creer_app_mac.sh              # crée dist/NetDiskMonitor.app
./macos/creer_app_mac.sh --installer  # idem, et la copie dans ~/Applications (Launchpad)
```

Lancez-la d'un double-clic dans le Finder ou avec `open dist/NetDiskMonitor.app` ; vous pouvez la garder dans le Dock. Au premier lancement, l'application copie le `config.toml` du projet (ou `config.example.toml` s'il est absent) dans `~/Library/Application Support/NetDiskMonitor/config.toml` : c'est ce fichier que l'IHM lit ensuite. Les moteurs ajoutés depuis l'IHM y sont enregistrés (liste `moteurs`) ; modifiez-le à la main pour changer par exemple la taille de la fenêtre, puis relancez l'application ; inutile de la reconstruire. Relancez le script après une modification du code de l'IHM.

L'application ne lance que l'IHM : le moteur doit tourner par ailleurs (`sudo cargo run -p engine` sur le Mac, ou sur le Pi).

## Paquets d'installation (dossier `dist/`)

```bash
./macos/creer_dmg.sh               # dist/NetDiskMonitor-<version>.dmg (IHM macOS)
./linux/creer_paquet_moteur.sh     # dist/netdiskmonitor-moteur-linux-arm64.tar.gz (moteur, Raspberry Pi)
./linux/creer_paquet_moteur.sh x86_64   # idem pour un PC Linux 64 bits
```

- **DMG macOS** : contient `NetDiskMonitor.app` universelle (Apple Silicon et Intel), un raccourci vers Applications (installation par glisser-déposer) et un `LISEZMOI.txt`. La configuration embarquée reprend le `config.toml` du projet **sans les identifiants Telegram** (seul le moteur les utilise). L'application n'est signée qu'« ad hoc » : au premier lancement sur un autre Mac, clic droit → « Ouvrir ».
- **Paquet Linux du moteur** : archive du dossier `netdiskmonitor/` (`engine`, `moteur.sh`, `config.example.toml`, `LISEZMOI.txt`), compilée avec `cargo-zigbuild` pour glibc 2.36 ou plus récente. Elle ne contient pas de `config.toml` : l'extraire par-dessus une installation existante (`tar -xzf netdiskmonitor-moteur-linux-arm64.tar.gz -C ~`) met à jour le moteur sans toucher à sa configuration.

## Compiler sans lancer

Pour compiler tous les composants du workspace :

```powershell
cargo build --workspace
```

## Linux (Raspberry Pi 5) : lancer les exécutables

### Compiler pour le Pi depuis macOS

La compilation croisée utilise `cargo-zigbuild` (installation unique : `brew install zig`, `cargo install cargo-zigbuild`, `rustup target add aarch64-unknown-linux-gnu`) :

```bash
cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.36
```

Les exécutables `engine` (moteur) et `NetDisk-ui` (IHM) sont produits dans `target/aarch64-unknown-linux-gnu/release/`. Ils nécessitent un Linux 64 bits (ARM64) avec glibc 2.36 ou plus récente, par exemple Raspberry Pi OS Bookworm 64 bits.

### Copier sur le Pi

```bash
ssh pi@<ip-du-pi> mkdir -p netdiskmonitor
scp target/aarch64-unknown-linux-gnu/release/engine \
    target/aarch64-unknown-linux-gnu/release/NetDisk-ui \
    config.toml pi@<ip-du-pi>:netdiskmonitor/
```

### Lancer sur le Pi

Les programmes lisent `config.toml` et écrivent leurs journaux (`network_events.log`, `noms_appareils.toml`) dans le dossier courant : placez-vous toujours dans le dossier d'installation avant de les lancer.

```bash
cd ~/netdiskmonitor
chmod +x engine NetDisk-ui     # une seule fois, si les droits d'exécution ont été perdus
./engine
```

Pour lancer l'IHM sur le Pi, ouvrez un second terminal depuis le bureau du Pi (l'IHM a besoin d'une session graphique X11 ou Wayland ; elle ne s'ouvre pas dans une session SSH simple) :

```bash
cd ~/netdiskmonitor
./NetDisk-ui
```

Pour laisser le moteur tourner après la fermeture de la fenêtre ou de la session SSH, utilisez le script `moteur.sh`, à copier une fois à côté de l'exécutable :

```bash
scp moteur.sh pi@<ip-du-pi>:netdiskmonitor/
ou 
rsync -av --rsync-path="sudo rsync" target/aarch64-unknown-linux-gnu/release/FICHIERouEXE pi5:/srv/NetDiskMonitor
```

Puis, sur le Pi :

```bash
~/netdiskmonitor/moteur.sh            # démarre le moteur détaché (équivaut à « start »)
~/netdiskmonitor/moteur.sh status     # indique s'il tourne, depuis quand, CPU et mémoire
~/netdiskmonitor/moteur.sh logs       # suit la sortie du moteur (Ctrl+C quitte le suivi, pas le moteur)
~/netdiskmonitor/moteur.sh restart    # redémarre, par exemple après une modification de config.toml
~/netdiskmonitor/moteur.sh stop       # arrêt propre
```

Le script se place lui-même dans son dossier, peut être lancé depuis n'importe où et refuse de démarrer un second moteur. La sortie du moteur est écrite dans `engine.log` (celle du lancement précédent est conservée dans `engine.log.1`), le PID dans `engine.pid`. `stop` envoie SIGTERM : le moteur s'arrête proprement, avec le message Telegram d'arrêt, et le script attend jusqu'à 40 secondes avant de forcer l'arrêt.

## Apparence de l'IHM

Le menu « Apparence » (en haut à droite, ou en bas de la barre latérale) propose quatre thèmes ; le choix s'applique tout de suite et est enregistré dans le `config.toml` de l'IHM (`theme_ihm`) :

- **Nuit** (par défaut) : thème sombre à accent turquoise, rangée de chiffres clés (disque le plus plein, appareils connectés, mouvements, état de Telegram) et interrupteurs pour les surveillances.
- **Clair** : cartes blanches sur fond gris clair, un anneau d'occupation par disque.
- **Console** : police à chasse fixe, noir et vert, barres de disque en caractères `█░` et pied de fenêtre vert.
- **Barre latérale** : les moteurs sont présentés dans une colonne à gauche, chacun avec son état, son disque le plus plein et son nombre d'appareils ; la barre de chaque disque porte un trait au niveau du seuil d'alerte.

## Connecter l'IHM à un ou plusieurs moteurs

L'IHM peut suivre plusieurs moteurs à la fois (par exemple ce Mac et un ou plusieurs Raspberry Pi) : chaque moteur a son onglet, sous l'en-tête. Chaque moteur garde ses propres réglages, enregistrés sur sa machine : surveillances disque et réseau, alertes Telegram et identifiants Telegram (chaque moteur envoie ses messages avec son propre bot ou chat). Le nom du moteur concerné est rappelé en tête de la barre. La pastille devant le nom indique son état : vert connecté, orange disque au-delà du seuil, rouge injoignable, gris connexion en cours. Tous les moteurs sont interrogés en permanence, même quand leur onglet n'est pas affiché : chacun voit l'IHM connectée et l'analyse automatique au seuil fonctionne partout. Les cases de surveillance, le menu « Alertes Telegram » et le pied de fenêtre concernent le moteur de l'onglet affiché.

- **Ajouter** : bouton « ＋ Ajouter un moteur », puis saisir l'adresse (`192.168.1.50`, `192.168.1.50:7878`, `pi.local`… ; port 7878 si absent) et un nom facultatif.
- **Modifier** ou **retirer** : clic droit sur l'onglet, ou sur la carte du moteur avec le thème Barre latérale (double-clic pour modifier). Il faut garder au moins un moteur.

La liste est enregistrée immédiatement dans le `config.toml` **de l'IHM** (clé `moteurs`, commentaires conservés ; pour l'application Mac : `~/Library/Application Support/NetDiskMonitor/config.toml`) et rouverte au lancement suivant. Si cette liste est absente ou vide, l'IHM utilise `adresse_moteur`. Les adresses données en argument sont prioritaires sur la liste, sans la modifier tant que vous ne changez rien depuis l'IHM :

```bash
cargo run -p NetDisk-ui -- 192.168.1.50:7878 192.168.1.51   # depuis les sources
./NetDisk-ui 192.168.1.50:7878                      # exécutable compilé (Linux/macOS)
```

Exemple complet : moteur sur le Pi (`192.168.1.50`), IHM sur un Mac ou un PC.

1. Sur la machine du moteur, faites-le écouter sur le réseau local (au lieu de `127.0.0.1` seulement) dans son `config.toml` :

   ```toml
   adresse_ecoute_moteur = "0.0.0.0:7878"
   ```

   En ligne de commande sur le Pi, puis redémarrage du moteur :

   ```bash
   cd ~/netdiskmonitor
   sed -i 's/^adresse_ecoute_moteur = .*/adresse_ecoute_moteur = "0.0.0.0:7878"/' config.toml
   ./moteur.sh restart
   ```

   Si un pare-feu est actif sur le Pi (par exemple `ufw`), autorisez le port : `sudo ufw allow 7878/tcp`.

2. Sur la machine de l'IHM, ajoutez le moteur depuis l'IHM (« ＋ Ajouter un moteur »), passez l'adresse en argument (voir ci-dessus) ou indiquez-la dans son `config.toml` :

   ```toml
   adresse_moteur = "192.168.1.50:7878"
   ```

   En ligne de commande, à la racine du projet :

   ```bash
   # Linux
   sed -i 's/^adresse_moteur = .*/adresse_moteur = "192.168.1.50:7878"/' config.toml
   # macOS
   sed -i '' 's/^adresse_moteur = .*/adresse_moteur = "192.168.1.50:7878"/' config.toml
   ```

   ```powershell
   # Windows (PowerShell)
   (Get-Content config.toml) -replace '^adresse_moteur = .*', 'adresse_moteur = "192.168.1.50:7878"' | Set-Content config.toml
   ```

3. Vérifiez que le moteur est joignable, puis lancez l'IHM :

   ```bash
   nc -vz 192.168.1.50 7878     # Linux/macOS
   cargo run -p NetDisk-ui              # ou ./NetDisk-ui avec l'exécutable compilé
   ```

   ```powershell
   Test-NetConnection 192.168.1.50 -Port 7878   # Windows
   ```

Le pied de la fenêtre affiche le nom et l'adresse du moteur de l'onglet affiché. Les alertes Telegram et les noms d'appareils choisis depuis l'IHM sont enregistrés sur la machine du moteur. L'interface TCP n'a pas d'authentification : n'ouvrez le port qu'au réseau local de confiance, jamais sur Internet.
