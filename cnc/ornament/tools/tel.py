"""One persistent telnet session to Grbl_ESP32 (single-client, ~60 s to notice a drop: never reconnect in a loop).
Usage: tel.py pre CMD... [--file F.nc [--zshift N] [--air]]
Sends pre-commands one at a time (wait ok), then streams the file with Grbl char-counting (RX 127 B)."""
import re, socket, sys, time
H, RX = "192.168.2.226", 127
def connect():
    for i in range(6):
        s = socket.create_connection((H, 23), timeout=5); s.settimeout(0.2)
        buf = b""; end = time.time() + 2
        while time.time() < end:
            try:
                d = s.recv(4096)
                if not d: break
                buf += d
            except socket.timeout: pass
        if b"Grbl" in buf or buf: return s
        s.close(); print("slot busy, waiting 75 s", flush=True); time.sleep(75)
    sys.exit("telnet slot never freed")
class G:
    def __init__(s): s.s = connect(); s.buf = ""; s.pending = []
    def lines(s, t=0.2):
        out = s.pending; s.pending = []; end = time.time() + t
        while True:
            try:
                d = s.s.recv(4096)
                if not d: raise SystemExit("connection closed")
                s.buf += d.decode(errors="replace")
            except socket.timeout: pass
            while "\n" in s.buf:
                l, s.buf = s.buf.split("\n", 1); l = l.strip()
                if l: out.append(l)
            if out or time.time() > end: return out
    def cmd(s, c, timeout=120):
        s.s.sendall((c + "\n").encode()); end = time.time() + timeout
        while time.time() < end:
            for l in s.lines(0.5):
                print("  ", l, flush=True)
                if l == "ok": return
                if l.startswith(("error", "ALARM")): raise SystemExit(f"{c} -> {l}")
        raise SystemExit(f"{c}: timeout")
    def status(s):
        s.s.sendall(b"?"); end = time.time() + 2
        while time.time() < end:
            got = s.lines(0.3); st = None
            for l in got:
                if l.startswith("<"): st = l
                else: s.pending.append(l)
            if st: return st
    def stream(s, lines):
        inflight = []; t0 = time.time(); i = 0; last = 0
        while i < len(lines) or inflight:
            while i < len(lines) and sum(map(len, inflight)) + len(lines[i]) + 1 <= RX:
                s.s.sendall((lines[i] + "\n").encode()); inflight.append(lines[i] + "\n"); i += 1
            for l in s.lines(0.1):
                if l == "ok": inflight.pop(0)
                elif l.startswith(("error", "ALARM")):
                    s.s.sendall(b"!"); raise SystemExit(f"ABORT near line {i - len(inflight)}: {inflight[:1]} -> {l}")
            if time.time() - last > 15:
                last = time.time(); st = s.status() or ""; print(f"{i}/{len(lines)} sent {time.time() - t0:.0f}s {st}", flush=True)
                if i == len(lines) and st.startswith("<Idle"): inflight = []
        while not (st := s.status() or "").startswith("<Idle"): time.sleep(1)
        print(f"DONE {len(lines)} lines {time.time() - t0:.0f}s {st}", flush=True)
def load(path, zshift=0.0, air=False):
    txt = re.sub(r"\(.*?\)", "", open(path).read(), flags=re.S)
    out = []
    for l in txt.splitlines():
        l = l.split(";")[0].strip()
        if not re.match(r"^[GMFSXYZT]", l): continue
        if air and re.match(r"M0?3\b", l): l = "M5"
        if air and re.match(r"G4\b", l): continue
        if zshift: l = re.sub(r"Z(-?[\d.]+)", lambda m: f"Z{float(m.group(1)) + zshift:.3f}", l)
        out.append(l)
    return out
if __name__ == "__main__":
    a = sys.argv[1:]; f = None; z = 0.0; air = "--air" in a
    if "--file" in a: f = a[a.index("--file") + 1]
    if "--zshift" in a: z = float(a[a.index("--zshift") + 1])
    pre = [x for x in a[: a.index("--file")] if True] if f else [x for x in a if x != "--air"]
    pre = [x for x in pre if x not in ("--air",)]
    g = G(); print("connected", g.status(), flush=True)
    for c in pre: print(">", c, flush=True); g.cmd(c)
    if f: g.stream(load(f, z, air))
    print("final", g.status(), flush=True)
