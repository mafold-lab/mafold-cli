"""A stand-in MCP server over stdio, for mafold-cli's tests."""
import base64, json, os, struct, sys, threading, time, zlib

lock = threading.Lock()


def say(msg):
    with lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def png(w, h):
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    rows = b"".join(b"\0" + b"\x20\x60\xc0" * w for _ in range(h))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def tool(name, about):
    return {"name": name, "description": about, "inputSchema": {"type": "object", "properties": {}}}


PAGES = {None: ([tool("add", "Add a and b"), tool("draw", "A picture of the view")], "2"), "2": ([tool("slow", "Takes a moment"), tool("die", "Ends it")], None)}


def call(id, name, args):
    text = lambda t: say({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": t}]}})
    if name == "add":
        text(f"{args['a'] + args['b']} {os.environ.get('GREETING', '')} {os.getpid()}")
    elif name == "draw":
        data = base64.b64encode(png(40, 30)).decode()
        say({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "The view."}, {"type": "image", "data": data, "mimeType": "image/png"}]}})
    elif name == "slow":
        time.sleep(0.4)
        text("done")
    elif name == "die":
        sys.stderr.write("Rhino closed\n")
        sys.stderr.flush()
        os._exit(1)
    else:
        say({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": f"no tool {name}"}})


print("starting up, not a message", flush=True)
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        say({"jsonrpc": "2.0", "id": 900, "method": "ping"})
        say({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "stand-in", "version": "1"}}})
    elif m.get("method") == "tools/list":
        tools, more = PAGES[m["params"].get("cursor")]
        say({"jsonrpc": "2.0", "id": m["id"], "result": {"tools": tools, **({"nextCursor": more} if more else {})}})
    elif m.get("method") == "tools/call":
        threading.Thread(target=call, args=(m["id"], m["params"]["name"], m["params"].get("arguments") or {})).start()
