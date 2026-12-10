#!/bin/bash
# run one ncSender job on pika and wait; prints final status + last log lines
B=http://192.168.2.30:8090; H='Content-Type: application/json'; f=$1
curl -s -m10 -X POST -H "$H" -d "{\"path\":\"$f\"}" $B/api/gcode-files/load >/dev/null
curl -s -m10 -X POST -H "$H" -d "{\"filename\":\"$f\"}" $B/api/gcode-job; echo
sleep 4
while :; do s=$(curl -s -m5 $B/api/gcode-job/status | python3 -c "import json,sys;j=json.load(sys.stdin)['job'];print(j['status'],j['currentLine'],'/',j['totalLines'])" 2>/dev/null); case "$s" in running*|"") sleep 3;; *) break;; esac; done
echo "$f: $s"; ssh -o BatchMode=yes 192.168.2.30 'grep -E "error|Job completed|Job started" ~/.config/ncSender/logs/20261017.log | tail -2' | cut -c1-170
case "$s" in completed*) ssh -o BatchMode=yes 192.168.2.30 'grep -E "error|Job started" ~/.config/ncSender/logs/20261017.log | tail -1' | grep -q "error" && exit 2; exit 0;; *) exit 1;; esac
