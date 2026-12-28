"""Download a URL in small ranges to survive flaky TLS."""
import os
import ssl
import sys
import time
import urllib.request

CHUNK = 2 * 1024 * 1024


def download(url: str, dest: str) -> None:
    ctx = ssl.create_default_context()
    total = 0
    try:
        req = urllib.request.Request(url, method="HEAD")
        with urllib.request.urlopen(req, context=ctx, timeout=60) as r:
            total = int(r.headers.get("Content-Length", "0"))
    except Exception as exc:
        print("HEAD failed", exc, flush=True)
    if total == 0:
        rreq = urllib.request.Request(url, headers={"Range": "bytes=0-0"})
        with urllib.request.urlopen(rreq, context=ctx, timeout=60) as r:
            cr = r.headers.get("Content-Range", "")
            # bytes 0-0/12345
            if "/" in cr:
                total = int(cr.split("/")[-1])
            r.read()
    print(f"size={total}", flush=True)
    os.makedirs(os.path.dirname(dest) or ".", exist_ok=True)
    existing = os.path.getsize(dest) if os.path.exists(dest) else 0
    mode = "ab" if existing else "wb"
    with open(dest, mode) as out:
        pos = existing
        while pos < total or total == 0:
            end = pos + CHUNK - 1
            if total:
                end = min(end, total - 1)
            headers = {"Range": f"bytes={pos}-{end}"}
            print(f"range {pos}-{end}", flush=True)
            for attempt in range(8):
                try:
                    rreq = urllib.request.Request(url, headers=headers)
                    with urllib.request.urlopen(rreq, context=ctx, timeout=60) as r:
                        data = r.read()
                    out.write(data)
                    out.flush()
                    pos += len(data)
                    print(f"got {len(data)} now={pos}/{total}", flush=True)
                    break
                except Exception as exc:
                    print(f"retry {attempt}: {exc}", flush=True)
                    time.sleep(1.5 * (attempt + 1))
            else:
                raise SystemExit(f"failed at {pos}")
            if total == 0:
                break
    print("done", os.path.getsize(dest), flush=True)


if __name__ == "__main__":
    download(sys.argv[1], sys.argv[2])
