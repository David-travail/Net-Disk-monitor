#!/usr/bin/env bash
# Lance le moteur NetDiskMonitor en arrière-plan, détaché du terminal :
# la fenêtre ou la session SSH peut être fermée sans arrêter le moteur.
#
# Usage : ./moteur.sh [start|stop|restart|status|logs]   (start par défaut)
#
# Le script se place dans son propre dossier : il doit être copié à côté de
# l'exécutable `engine` et de `config.toml` (par exemple ~/netdiskmonitor).

set -u

DOSSIER="$(cd "$(dirname "$0")" && pwd)"
EXECUTABLE="$DOSSIER/engine"
FICHIER_PID="$DOSSIER/engine.pid"
JOURNAL="$DOSSIER/engine.log"
# Le moteur attend jusqu'à 30 s l'envoi des messages Telegram en attente.
DELAI_ARRET_SECONDES=40

cd "$DOSSIER" || exit 1

# Renvoie le PID du moteur s'il tourne, sinon rien (code de sortie 1).
pid_moteur() {
    local pid
    if [ -f "$FICHIER_PID" ]; then
        pid="$(cat "$FICHIER_PID" 2>/dev/null)"
        if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null \
            && ps -p "$pid" -o args= 2>/dev/null | grep -qF "$EXECUTABLE"; then
            echo "$pid"
            return 0
        fi
        rm -f "$FICHIER_PID"
    fi
    return 1
}

demarrer() {
    local pid
    if pid="$(pid_moteur)"; then
        echo "Le moteur tourne déjà (PID $pid)."
        return 0
    fi
    if [ ! -x "$EXECUTABLE" ]; then
        chmod +x "$EXECUTABLE" 2>/dev/null || {
            echo "Exécutable introuvable : $EXECUTABLE" >&2
            return 1
        }
    fi

    # Journal du démarrage précédent conservé en engine.log.1.
    [ -f "$JOURNAL" ] && mv -f "$JOURNAL" "$JOURNAL.1"

    # setsid : nouvelle session, sans terminal de contrôle (pas de SIGHUP à la
    # fermeture de la fenêtre) ; nohup en complément si setsid est absent.
    if command -v setsid >/dev/null 2>&1; then
        setsid nohup "$EXECUTABLE" >"$JOURNAL" 2>&1 </dev/null &
    else
        nohup "$EXECUTABLE" >"$JOURNAL" 2>&1 </dev/null &
    fi
    echo $! >"$FICHIER_PID"

    sleep 2
    if pid="$(pid_moteur)"; then
        echo "Moteur démarré (PID $pid). Journal : $JOURNAL"
        echo "Vous pouvez fermer cette fenêtre."
    else
        echo "Le moteur s'est arrêté au démarrage. Dernières lignes du journal :" >&2
        tail -n 20 "$JOURNAL" >&2
        return 1
    fi
}

arreter() {
    local pid i
    if ! pid="$(pid_moteur)"; then
        echo "Le moteur ne tourne pas."
        return 0
    fi
    # SIGTERM : arrêt propre (message Telegram d'arrêt, vidage de la file).
    kill -TERM "$pid"
    printf "Arrêt du moteur (PID %s)" "$pid"
    for ((i = 0; i < DELAI_ARRET_SECONDES; i++)); do
        if ! kill -0 "$pid" 2>/dev/null; then
            rm -f "$FICHIER_PID"
            echo " : arrêté."
            return 0
        fi
        printf "."
        sleep 1
    done
    echo " : pas de réponse, arrêt forcé."
    kill -KILL "$pid" 2>/dev/null
    rm -f "$FICHIER_PID"
}

statut() {
    local pid
    if pid="$(pid_moteur)"; then
        echo "Le moteur tourne (PID $pid)."
        ps -p "$pid" -o pid=,etime=,%cpu=,rss= \
            | awk '{printf "Depuis %s, CPU %s %%, mémoire %.1f Mio\n", $2, $3, $4/1024}'
    else
        echo "Le moteur ne tourne pas."
        return 1
    fi
}

case "${1:-start}" in
    start)   demarrer ;;
    stop)    arreter ;;
    restart) arreter && demarrer ;;
    status)  statut ;;
    logs)    exec tail -n 50 -f "$JOURNAL" ;;
    *)
        echo "Usage : $0 [start|stop|restart|status|logs]" >&2
        exit 2
        ;;
esac
