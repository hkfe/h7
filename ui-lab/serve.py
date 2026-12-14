"""H7 UI lab: serves the variant gallery and records votes.

Run: python serve.py   then open http://127.0.0.1:8787
"""
import json
import pathlib
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

ROOT = pathlib.Path(__file__).resolve().parent
VARIANTS = ROOT / "variants"
VOTES = ROOT / "votes.json"


def load_votes():
    try:
        return json.loads(VOTES.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


class Handler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(ROOT), **kwargs)

    def log_message(self, *args):
        pass

    def send_json(self, data, code=200):
        body = json.dumps(data).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/api/variants":
            votes = load_votes()
            items = []
            for meta in sorted(VARIANTS.glob("*/meta.json")):
                try:
                    m = json.loads(meta.read_text(encoding="utf-8"))
                except ValueError:
                    continue
                m["id"] = meta.parent.name
                m["mtime"] = meta.parent.joinpath("index.html").stat().st_mtime if meta.parent.joinpath("index.html").exists() else 0
                m["vote"] = votes.get(m["id"], {})
                items.append(m)
            items.sort(key=lambda m: m["mtime"], reverse=True)
            return self.send_json(items)
        return super().do_GET()

    def do_POST(self):
        if self.path == "/api/vote":
            length = int(self.headers.get("Content-Length", 0))
            data = json.loads(self.rfile.read(length) or b"{}")
            votes = load_votes()
            entry = votes.setdefault(data["id"], {})
            if "score" in data:
                entry["score"] = data["score"]
            if "note" in data:
                entry["note"] = data["note"]
            VOTES.write_text(json.dumps(votes, indent=2), encoding="utf-8")
            return self.send_json({"ok": True})
        self.send_json({"error": "not found"}, 404)


if __name__ == "__main__":
    print("H7 UI lab on http://127.0.0.1:8787")
    ThreadingHTTPServer(("127.0.0.1", 8787), Handler).serve_forever()
