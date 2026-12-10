"""Stream a .nc file to Grbl_ESP32 via ESP3D (/command send, ws:81 read), one line per 'ok'. Aborts on error/ALARM."""
import asyncio, re, sys, time, urllib.parse, urllib.request, websockets
H="192.168.2.226"
def send(cmd):
    urllib.request.urlopen(f"http://{H}/command?plain="+urllib.parse.quote(cmd),timeout=10).read()
def clean(l):
    l=re.sub(r"\(.*?\)","",l).split(";")[0].strip()
    return l
async def main(path, zshift, nospindle):
    txt=re.sub(r"\(.*?\)","",open(path).read(),flags=re.S)
    lines=[clean(l) for l in txt.splitlines()]
    lines=[l for l in lines if re.match(r"^[GMFSXYZT]",l)]
    if zshift or nospindle:
        out=[]
        for l in lines:
            if nospindle and re.match(r"M0?3\b",l): l="M5"
            if nospindle and re.match(r"G4\b",l): continue
            if zshift: l=re.sub(r"Z(-?[\d.]+)",lambda m:f"Z{float(m.group(1))+zshift:.3f}",l)
            out.append(l)
        lines=out
    q=asyncio.Queue()
    async with websockets.connect(f"ws://{H}:81/",subprotocols=["arduino"]) as ws:
        async def reader():
            buf=""
            while True:
                m=await ws.recv()
                if isinstance(m,bytes):
                    buf+=m.decode(errors="replace")
                    while "\n" in buf:
                        ln,buf=buf.split("\n",1); ln=ln.strip()
                        if ln=="ok" or ln.startswith(("error","ERROR","ALARM")): await q.put(ln)
        rt=asyncio.create_task(reader())
        t0=time.time()
        for i,l in enumerate(lines):
            send(l)
            r=await asyncio.wait_for(q.get(),timeout=120)
            if r!="ok":
                print(f"ABORT line {i}: {l!r} -> {r}",flush=True); send("!"); return 1
            if i%200==0: print(f"{i}/{len(lines)} {time.time()-t0:.0f}s {l}",flush=True)
        print(f"DONE {len(lines)} lines {time.time()-t0:.0f}s",flush=True)
        rt.cancel()
if __name__=="__main__":
    a=sys.argv; sys.exit(asyncio.run(main(a[1], float(a[2]) if len(a)>2 else 0, "--air" in a)) or 0)
