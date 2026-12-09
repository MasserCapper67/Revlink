#!/bin/bash
# N Wangan cabinets (2 to 4) on one Linux PC, each in its own network
# namespace on a virtual switch, like N machines on a LAN: cabinet 1 hosts a
# drop-in room, the others join it. Run from the repo root as
#   unshare -Urn tools/linux/netns-room.sh 3
# Build first (cargo build; the Windows hooks with the windows-gnu target).
# OUTER_UID / OUTER_GID: your normal user and group id (default 1000).
# Seats 2..N use prefixes prefix-wangan-2.. and cards aime-2.txt.. (made on
# first use). INPUT_DIR: a folder with in1.txt..inN.txt for scripted controls
# (REVLINK_INPUT_FILE). Logs: logs/wmhook.log, wmhook-seat2.log, ...; stdout of each
# rl-play in $TMPDIR/cabinet-N.out. RELAY=1 sends everything through the
# lobby server's relay (the internet path when no direct one opens).
N=${1:-3}
T=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${TMPDIR:-/tmp}
U=${OUTER_UID:-1000}
G=${OUTER_GID:-1000}
ip link set lo up
ip link add br0 type bridge
ip link set br0 up
PIDS=()
for i in $(seq 1 "$N"); do
    # A network namespace kept alive by a sleeping process.
    unshare -n sleep 100000 &
    PIDS+=($!)
done
sleep 1
for i in $(seq 1 "$N"); do
    pid=${PIDS[$((i - 1))]}
    ip link add "h$i" type veth peer name "c$i"
    ip link set "c$i" netns "$pid"
    ip link set "h$i" master br0
    ip link set "h$i" up
    nsenter -t "$pid" -n sh -c "ip link set lo up; ip addr add 10.9.0.$i/24 dev c$i; ip link set c$i up; ip route add default via 10.9.0.1 2>/dev/null || ip route add default dev c$i"
done
cd "$T" || exit 1
run() { # seat, then rl-play arguments
    local seat=$1 pid=${PIDS[$(($1 - 1))]}
    shift
    local suffix=""
    [ "$seat" -gt 1 ] && suffix=$seat
    local input=""
    [ -n "$INPUT_DIR" ] && input="Z:$(echo "$INPUT_DIR/in$seat.txt" | tr / '\\')"
    REVLINK_INPUT_FILE=$input REVLINK_PREFIX_SUFFIX=$suffix nsenter -t "$pid" -n unshare -U --map-user="$U" --map-group="$G" \
        ./target/debug/rl-play --game games/WanganMaximumTune6RR --windowed "$@" > "$OUT/cabinet-$seat.out" 2>&1 &
}
RELAY_ARG=""
[ "$RELAY" = 1 ] && RELAY_ARG="--force-relay"
run 1 host --bind 0.0.0.0:47123 --players "$N" --nickname "Seat 1" $RELAY_ARG
sleep 2
for i in $(seq 2 "$N"); do
    run "$i" join 10.9.0.1:47123 --nickname "Seat $i" $RELAY_ARG
    sleep 1
done
wait
