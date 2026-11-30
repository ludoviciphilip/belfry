#!/bin/bash
# End-to-end test of automatic reconnection, without sudo: run inside `unshare -rn`.
# Host A and guest B are connected; then A's public address changes (the old
# one disappears) and A restarts. B must find A's new code in the (local) DHT
# and reconnect without a new code being shared.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
D=$ROOT/target/debug/belfryd
ENG=$ROOT/src-tauri/engine
W=${TMPDIR:-/tmp}/belfry-e2e-move; rm -rf "$W"; mkdir -p "$W"
ip link set lo up
unshare -n sleep 600 & BPID=$!
sleep 0.3
inB() { nsenter -t $BPID -n "$@"; }
ip link add vA type veth peer name vB netns $BPID
ip addr add 192.168.77.1/24 dev vA; ip addr add 192.168.77.100/24 dev vA; ip link set vA up
inB sh -c 'ip link set lo up; ip addr add 192.168.77.2/24 dev vB; ip link set vB up'

$ROOT/target/debug/examples/dht_testnet 192.168.77.100 > $W/dht.txt & DHTPID=$!
for i in $(seq 1 20); do [ -s $W/dht.txt ] && break; sleep 0.2; done
export BELFRY_DHT_BOOTSTRAP=$(head -1 $W/dht.txt)
echo "DHT local: $BELFRY_DHT_BOOTSTRAP" | cut -c1-80

startA() { BELFRY_DATA_DIR=$W/A BELFRY_ADVERTISE_V4=$1 BELFRY_ADVERTISE_V6=none $D run --engine-dir "$ENG" >> $W/A.out 2>&1 & APID=$!; }
startA 192.168.77.1
BELFRY_DATA_DIR=$W/B BELFRY_ADVERTISE_V4=none BELFRY_ADVERTISE_V6=none \
  nsenter -t $BPID -n $D run --engine-dir "$ENG" > $W/B.out 2>&1 & BDPID=$!
trap 'kill $APID $BDPID $DHTPID 2>/dev/null; wait 2>/dev/null; kill $BPID 2>/dev/null' EXIT
sleep 1
api() {
  local who=$1 m=$2 p=$3 body=${4:-}
  local tok; tok=$(cat $W/$who/token)
  local cmd=(curl -s -X "$m" -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' "http://127.0.0.1:47830$p")
  [ -n "$body" ] && cmd+=(-d "$body")
  if [ "$who" = B ]; then inB "${cmd[@]}"; else "${cmd[@]}"; fi
}
j() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
state() { api $1 GET /v1/status | j "d['rooms'][0]['state']"; }

R=$(api A POST /v1/rooms '{"name":"Bloodborne coop","nickname":"Luis"}')
CODE=$(echo "$R" | j "d['code']")
api B POST /v1/join "{\"code\":\"$CODE\",\"nickname\":\"Mozinha\"}" > /dev/null
for i in $(seq 1 30); do [ "$(state B)" = online ] && break; sleep 1; done
echo "B online após ${i}s com o código original"
echo "== esperando A publicar na DHT"
for i in $(seq 1 30); do grep -q "beacon publish failed" $W/A.out && { echo "falha:"; tail -3 $W/A.out; }; sleep 1; [ $i -ge 12 ] && break; done

echo "== o IP do host muda: 192.168.77.1 some, entra 192.168.77.9; host reinicia"
kill $APID; wait $APID 2>/dev/null
ip addr del 192.168.77.1/24 dev vA; ip addr add 192.168.77.9/24 dev vA
startA 192.168.77.9
T0=$(date +%s)
HOST=$(echo "$R" | j "d['host_ip']")
for i in $(seq 1 90); do [ "$(state B)" != online ] && break; sleep 1; done
echo "B percebeu a queda após $(( $(date +%s) - T0 ))s: $(state B)"
for i in $(seq 1 150); do
  inB ping -c 1 -W 1 $HOST > /dev/null 2>&1 && [ "$(state B)" = online ] && break; sleep 1
done
echo "B: $(state B) após $(( $(date +%s) - T0 ))s, sem receber código novo"
grep -h "host moved" $W/B.out | head -2
echo "== ping pelo túnel"; inB ping -c 2 -W 2 $HOST | tail -2
echo "== fim"
