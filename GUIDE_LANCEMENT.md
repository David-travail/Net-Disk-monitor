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

Par défaut, le moteur n'écoute que sur `127.0.0.1`. Pour connecter une IHM depuis une autre machine, configurez l'adresse d'écoute du moteur sur une interface réseau appropriée et définissez `adresse_moteur` avec l'adresse correspondante dans la configuration de l'IHM. L'interface TCP ne fournit pas d'authentification ; ne l'exposez pas à un réseau non fiable.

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
   cargo run -p ui
   ```

Le client ouvre une fenêtre graphique qui affiche l'occupation des disques et les appareils présents dans la table ARP. Dans le bloc « Fichiers volumineux », cochez le ou les disques à analyser (boutons « Tous » / « Aucun » pour aller plus vite), puis lancez l'analyse : elle recherche les fichiers selon `taille_min_fichier_volumineux_mio` (au maximum `nombre_max_fichiers_volumineux` résultats). Un disque est analysé sans descendre dans les autres disques montés à l'intérieur (par exemple une clé USB sous `/Volumes`), qui ne sont analysés que s'ils sont cochés. Lorsqu'un disque dépasse le seuil d'alerte, seuls les disques concernés sont analysés automatiquement ; sélectionnez ensuite les fichiers à supprimer et confirmez l'action. Le bouton « Effacer la liste » masque les résultats (sans supprimer aucun fichier) pour repartir de zéro avant une nouvelle analyse. Le nom des appareils est découvert automatiquement : le moteur interroge chaque appareil en mDNS (Bonjour/Avahi : Mac, iPhone, imprimantes, box, Linux…), puis par DNS inverse. Les appareils qui ne répondent à aucune des deux méthodes (certaines caméras, prises connectées…) restent sans nom : cliquez sur ✏ (ou double-cliquez sur le nom) pour leur en donner un. Ce nom personnalisé est associé à l'adresse MAC, enregistré par le moteur dans `noms_appareils.toml` et utilisé dans l'IHM, la console, `network_events.log` et les alertes Telegram. Une adresse MAC « privée » (aléatoire, fréquente sur les téléphones) est signalée au survol : si l'appareil en change, le nom ne le suit pas.

La machine sur laquelle tourne le moteur apparaît en tête de la liste avec l'état « cette machine » ; elle n'est jamais signalée comme connectée ou déconnectée. Sous macOS, sa vraie adresse MAC n'est lisible que dans la table ARP : si elle reste vide (« — »), lancez le moteur avec `sudo`. **Sous macOS, le moteur doit être lancé avec `sudo`** (`sudo cargo run -p engine` ou `sudo ./engine`) : sans les droits administrateur, la table ARP lue est vide, aucun appareil n'est détecté et aucune notification de connexion/déconnexion n'est envoyée. Le moteur le signale alors par un avertissement dans sa console et dans le bloc « Appareils du réseau local » de l'IHM. Sous Linux (Raspberry Pi), `sudo` n'est pas nécessaire.

La section « Appareils du réseau local » indique pour chaque appareil s'il est connecté ou s'il ne répond plus depuis un ou plusieurs scans ; la section « Mouvements récents » liste les dernières connexions et déconnexions, la plus récente en premier. Les cases « Surveillance disque » et « Surveillance réseau » de l'en-tête activent ou désactivent ces tâches à chaud ; ce choix est perdu au redémarrage du moteur, qui reprend les valeurs de `config.toml`. Le menu « Alertes Telegram » de l'en-tête permet de cocher les événements qui envoient un message Telegram (seuil d'occupation disque, nouvel appareil, connexion/déconnexion, démarrage/arrêt) ; ce choix est appliqué immédiatement et enregistré dans le `config.toml` du moteur (réglages `alerte_*_telegram`, commentaires conservés), il est donc conservé au redémarrage. Les données de statut sont actualisées selon `intervalle_actualisation_ihm_secondes`. Si le moteur ne répond pas, un message d'erreur s'affiche dans la fenêtre et le client continue de réessayer.

Le pied de la fenêtre affiche la charge CPU (en pourcentage de la capacité totale de la machine, tous cœurs confondus) et la mémoire consommées par le processus moteur lui-même, mesurées toutes les 5 secondes.

Les messages Telegram du moteur passent par une file d'envoi : ils partent un par un, dans l'ordre des événements. Si un envoi échoue (réseau coupé, DNS, délai dépassé, limite de débit Telegram), il est réessayé après 5 s, 10 s, 20 s… puis toutes les 5 minutes, pendant 6 heures au plus ; un message envoyé avec plus d'une minute de retard indique l'heure réelle de l'événement. Les échecs et nouveaux essais sont affichés dans la console du moteur. À l'arrêt, le moteur attend jusqu'à 30 secondes que les messages en attente soient envoyés.

Avec la case « Démarrage / arrêt » (`alerte_demarrage_arret_telegram = true`), le moteur envoie un message à son démarrage et à son arrêt (`Ctrl+C`), ainsi qu'à la connexion et à la déconnexion de chaque IHM. C'est le moteur qui détecte les IHM : une IHM est « connectée » à sa première demande d'état, « fermée » quand on ferme sa fenêtre, et « déconnectée » si elle ne donne plus de nouvelles pendant trois intervalles d'actualisation plus 10 secondes (fermeture brutale, réseau coupé). L'IHM n'a donc pas besoin des identifiants Telegram. Fermer le terminal du moteur au lieu de faire `Ctrl+C` l'arrête sans message.

Le client peut être démarré même si le serveur n'est pas encore lancé : la fenêtre indique l'erreur de connexion et réessaie automatiquement. Arrêtez le moteur avec `Ctrl+C` dans le premier terminal et fermez la fenêtre du client normalement.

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

Les exécutables `engine` et `ui` sont produits dans `target/aarch64-unknown-linux-gnu/release/`. Ils nécessitent un Linux 64 bits (ARM64) avec glibc 2.36 ou plus récente, par exemple Raspberry Pi OS Bookworm 64 bits.

### Copier sur le Pi

```bash
ssh pi@<ip-du-pi> mkdir -p netdiskmonitor
scp target/aarch64-unknown-linux-gnu/release/engine \
    target/aarch64-unknown-linux-gnu/release/ui \
    config.toml pi@<ip-du-pi>:netdiskmonitor/
```

### Lancer sur le Pi

Les programmes lisent `config.toml` et écrivent leurs journaux (`network_events.log`, `noms_appareils.toml`) dans le dossier courant : placez-vous toujours dans le dossier d'installation avant de les lancer.

```bash
cd ~/netdiskmonitor
chmod +x engine ui     # une seule fois, si les droits d'exécution ont été perdus
./engine
```

Pour lancer l'IHM sur le Pi, ouvrez un second terminal depuis le bureau du Pi (l'IHM a besoin d'une session graphique X11 ou Wayland ; elle ne s'ouvre pas dans une session SSH simple) :

```bash
cd ~/netdiskmonitor
./ui
```

Pour laisser le moteur tourner après la fermeture de la fenêtre ou de la session SSH, utilisez le script `moteur.sh`, à copier une fois à côté de l'exécutable :

```bash
scp moteur.sh pi@<ip-du-pi>:netdiskmonitor/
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

## Connecter l'IHM au moteur d'une machine distante

L'IHM se connecte à l'adresse `adresse_moteur` de **son** `config.toml`, ou à l'adresse donnée en argument, qui est prioritaire :

```bash
cargo run -p ui -- 192.168.1.50:7878   # depuis les sources
./ui 192.168.1.50:7878                 # exécutable compilé (Linux/macOS)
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

2. Sur la machine de l'IHM, passez l'adresse en argument (voir ci-dessus) ou, pour la rendre permanente, indiquez-la dans son `config.toml` :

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
   cargo run -p ui              # ou ./ui avec l'exécutable compilé
   ```

   ```powershell
   Test-NetConnection 192.168.1.50 -Port 7878   # Windows
   ```

Le pied de la fenêtre affiche l'adresse du moteur utilisée. Les alertes Telegram et les noms d'appareils choisis depuis l'IHM sont enregistrés sur la machine du moteur. L'interface TCP n'a pas d'authentification : n'ouvrez le port qu'au réseau local de confiance, jamais sur Internet.
