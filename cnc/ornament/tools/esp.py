"""Talk to Grbl_ESP32 via ESP3D: send with /command, read output from ws :81."""
import asyncio, sys, urllib.parse, urllib.request, websockets
H="192.168.2.226"
def send(cmd):
    urllib.request.urlopen(f"http://{H}/command?plain="+urllib.parse.quote(cmd),timeout=5).read()
async def run(cmds, wait=3):
    async with websockets.connect(f"ws://{H}:81/", subprotocols=["arduino"]) as ws:
        async def reader():
            while True:
                m=await ws.recv()
                if isinstance(m,bytes): print(m.decode(errors="replace"),end="",flush=True)
        t=asyncio.create_task(reader())
        for c in cmds:
            send(c); await asyncio.sleep(0.4)
        await asyncio.sleep(wait); t.cancel()
if __name__=="__main__":
    w=float(sys.argv[1]); asyncio.run(run(sys.argv[2:],w))
