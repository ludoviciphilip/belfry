#!/bin/bash
# End-to-end test of "enter through a friend", without sudo: run inside `unshare -rn`.
#   A (host)  --veth 192.168.77.0/24--  B (guest, public 10.200.0.2)  --veth 192.168.88.0/24--  C
# C has no route to A. B is reachable by both. After B says hello, A's code
# carries B as an entry point; C joins with that code and must reach A.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
D=$ROOT/target/debug/belfryd
ENG=$ROOT/src-tauri/engine
W=${TMPDIR:-/tmp}/belfry-e2e-relay; rm -rf "$W"; mkdir -p "$W"
ip link set lo up
unshare -n sleep 600 & BPID=$!
unshare -n sleep 600 & CPID=$!
sleep 0.3
inB() { nsenter -t $BPID -n "$@"; }
inC() { nsenter -t $CPID -n "$@"; }
ip link add vA type veth peer name vB netns $BPID
ip addr add 192.168.77.1/24 dev vA; ip link set vA up
ip route add 10.200.0.2/32 via 192.168.77.2
inB sh -c 'ip link set lo up; ip addr add 10.200.0.2/32 dev lo; ip addr add 192.168.77.2/24 dev vB; ip link set vB up'
inB ip link add vB2 type veth peer name vC netns $CPID
inB sh -c 'ip addr add 192.168.88.1/24 dev vB2; ip link set vB2 up'
inC sh -c 'ip link set lo up; ip addr add 192.168.88.2/24 dev vC; ip link set vC up; ip route add 10.200.0.2/32 via 192.168.88.1'

run() { # run NAME V4 nsenter-prefix...
  local n=$1 v4=$2; shift 2
  BELFRY_DATA_DIR=$W/$n BELFRY_ADVERTISE_V4=$v4 BELFRY_ADVERTISE_V6=none "$@" $D run --engine-dir "$ENG" > $W/$n.out 2>&1 &
}
run A 192.168.77.1; APID=$!
run B 10.200.0.2 nsenter -t $BPID -n; BDPID=$!
run C 192.168.88.2 nsenter -t $CPID -n; CDPID=$!
trap 'kill $APID $BDPID $CDPID 2>/dev/null; wait 2>/dev/null; kill $BPID $CPID 2>/dev/null' EXIT
sleep 1
api() { # api A|B|C METHOD PATH [json]
  local who=$1 m=$2 p=$3 body=${4:-}
  local tok; tok=$(cat $W/$who/token)
  local cmd=(curl -s -X "$m" -H "Authorization: Bearer $tok" -H 'Content-Type: application/json' "http://127.0.0.1:47830$p")
  [ -n "$body" ] && cmd+=(-d "$body")
  case $who in B) inB "${cmd[@]}" ;; C) inC "${cmd[@]}" ;; *) "${cmd[@]}" ;; esac
}
j() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
wait_online() { # wait_online WHO SECONDS
  for i in $(seq 1 $2); do
    [ "$(api $1 GET /v1/status | j "d['rooms'][0]['state']")" = online ] && { echo "$1 online após ${i}s"; return 0; }
    sleep 1
  done; echo "$1 NÃO ficou online"; return 1
}

echo "== C não alcança A diretamente (esperado: falha)"
inC curl -s -m 2 -o /dev/null -w '%{http_code}\n' http://192.168.77.1:47830/ || echo "sem rota, ok"
R=$(api A POST /v1/rooms '{"name":"Bloodborne coop","nickname":"Luis"}')
ID=$(echo "$R" | j "d['id']"); CODE0=$(echo "$R" | j "d['code']")
echo "código inicial: ${#CODE0} caracteres"
api B POST /v1/join "{\"code\":\"$CODE0\",\"nickname\":\"Maria\"}" > /dev/null
wait_online B 30
echo "== esperando o hello de B chegar no host"
for i in $(seq 1 60); do
  via=$(api A GET /v1/status | j "d['rooms'][0]['reach']['via']")
  [ "$via" != "[]" ] && break; sleep 1
done
echo "após ${i}s: $(api A GET /v1/status | j "d['rooms'][0]['reach']")"
CODE1=$(api A GET /v1/status | j "d['rooms'][0]['code']")
echo "código com entrada alternativa: ${#CODE1} caracteres"
api C POST /v1/join "{\"code\":\"$CODE1\",\"nickname\":\"Joao\"}" > /dev/null
wait_online C 45
echo "== membros vistos por C"
api C GET /v1/status | j "[(m['name'], m['ip'], m['link']) for m in d['rooms'][0]['members']]"
HOST=$(echo "$R" | j "d['host_ip']")
echo "== jogo: C conecta em $HOST:9307 (TCP) através de B"
python3 - "$HOST" "$CPID" <<'EOF'
import socket, threading, subprocess, sys
host, cpid = sys.argv[1], sys.argv[2]
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((host, 9307)); s.listen()
def tcp():
    c, a = s.accept(); c.send(b'pong:' + c.recv(64))
threading.Thread(target=tcp, daemon=True).start()
client = f'import socket; c = socket.create_connection(("{host}", 9307), 8); c.send(b"joao"); print("TCP:", c.recv(64))'
r = subprocess.run(['nsenter', '-t', cpid, '-n', 'python3', '-c', client], capture_output=True, text=True, timeout=20)
print(r.stdout.strip() or r.stderr.strip()[-300:])
EOF
echo "== chat de C chega no host"
api C POST /v1/rooms/$ID/chat '{"text":"entrei pelo PC da Maria"}' > /dev/null; sleep 2
api A GET "/v1/rooms/$ID/chat?since=0" | j "[(m['from'], m['text']) for m in d]"
echo "== relatório de alcance no host (após hello de C)"
for i in $(seq 1 40); do
  r=$(api A GET /v1/status | j "d['rooms'][0]['reach']['v4_fail']"); [ "$r" != "[]" ] && break; sleep 1
done
api A GET /v1/status | j "d['rooms'][0]['reach']"
echo "== fim"
