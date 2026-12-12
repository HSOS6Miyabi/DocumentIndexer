"""Exercise the real CloudSync server, sync agent and DocumentIndexer processes."""
import argparse
import contextlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib


SYNC_TOKEN = "integration-cloudsync-access-token"
INDEX_TOKEN = "integration-document-indexer-token"
DESKTOP_TOKEN = "integration-desktop-access-token"


def port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def request(origin, path, token, data=None):
    headers = {"Authorization": f"Bearer {token}"}
    if data is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(data).encode()
    req = urllib.request.Request(origin + path, data=data, headers=headers)
    with urllib.request.urlopen(req, timeout=20) as response:
        return response.headers, response.read()


def json_request(origin, path, token, data=None):
    return json.loads(request(origin, path, token, data)[1])


def until(description, check, timeout=90):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            result = check()
            if result:
                return result
        except (OSError, ValueError, KeyError) as error:
            last = error
        time.sleep(0.3)
    raise AssertionError(f"{description} did not become ready: {last}")


def png(rgb):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    pixels = (b"\0" + bytes(rgb) * 512) * 128
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", 512, 128, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(pixels))
            + chunk(b"IEND", b""))


def terminate(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def run(document_indexer, cloudsync, managed=False):
    with tempfile.TemporaryDirectory(prefix="cloudsync-document-indexer-") as temporary:
        directory = Path(temporary)
        server_root = directory / "server-files"
        local_root = directory / "desktop-files"
        server_root.mkdir()
        local_root.mkdir()
        (server_root / "report.txt").write_text("cloudindexneedle project report", encoding="utf-8")
        (server_root / "image.png").write_bytes(png((10, 20, 30)))
        desktop_data = directory / "desktop-state"
        desktop_data.mkdir()
        # Leave the report unindexed on the desktop so the search result must
        # come from the remote document service.
        (desktop_data / "config.json").write_text(json.dumps({
            "indexing": {"exclude_patterns": ["report.txt"]}
        }), encoding="utf-8")
        index_port, sync_port, desktop_port = port(), port(), port()
        while len({index_port, sync_port, desktop_port}) != 3:
            index_port, sync_port, desktop_port = port(), port(), port()
        index_url = f"http://127.0.0.1:{index_port}"
        sync_url = f"http://127.0.0.1:{sync_port}"
        desktop_url = f"http://127.0.0.1:{desktop_port}"
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("DOCUMENT_INDEXER_", "CLOUDSYNC_"))}
        logs = []

        with contextlib.ExitStack() as stack:
            def start(name, executable, args, variables):
                log = directory / f"{name}.log"
                logs.append(log)
                stream = stack.enter_context(log.open("wb"))
                process = subprocess.Popen([str(executable), *args],
                                           env=env | variables, stdout=stream, stderr=subprocess.STDOUT)
                stack.callback(terminate, process)
                return process

            try:
                index_env = {"DOCUMENT_INDEXER_CLOUD_EXPORT_ROOT": str(server_root),
                             "DOCUMENT_INDEXER_TOKEN": INDEX_TOKEN}
                if managed:
                    index_env.update({
                        "DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE": str(cloudsync),
                        "DOCUMENT_INDEXER_CLOUDSYNC_SERVER_LISTEN": f"127.0.0.1:{sync_port}",
                        "CLOUDSYNC_TOKEN": SYNC_TOKEN,
                    })
                indexer = start("index", document_indexer,
                                ["serve", "--listen", f"127.0.0.1:{index_port}",
                                 "--data-dir", str(directory / "index-state")], index_env)
                until("server index", lambda: json_request(index_url, "/api/status", INDEX_TOKEN)["documents"] >= 1)
                if managed:
                    status = json_request(index_url, "/api/cloud/status", INDEX_TOKEN)
                    assert status["mode"] == "server" and status["transport"] == "pipe", status
                else:
                    start("sync", cloudsync,
                          ["server", "--root", str(server_root), "--state", str(directory / "sync-state"),
                           "--listen", f"127.0.0.1:{sync_port}", "--interval", "1"],
                          {"CLOUDSYNC_TOKEN": SYNC_TOKEN, "CLOUDSYNC_DOCUMENT_INDEXER_URL": index_url,
                           "CLOUDSYNC_DOCUMENT_INDEXER_TOKEN": INDEX_TOKEN})
                until("cloud search", lambda: json_request(sync_url, "/v1/index/search", SYNC_TOKEN,
                                                           {"query": "cloudindexneedle"})["hits"])
                start("desktop", document_indexer,
                      ["serve", "--listen", f"127.0.0.1:{desktop_port}", "--data-dir", str(desktop_data)],
                      {"DOCUMENT_INDEXER_TOKEN": DESKTOP_TOKEN,
                       "DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE": str(cloudsync),
                       "DOCUMENT_INDEXER_CLOUDSYNC_ROOT": str(local_root),
                       "DOCUMENT_INDEXER_CLOUDSYNC_URL": sync_url,
                       "CLOUDSYNC_TOKEN": SYNC_TOKEN})
                roots = until("desktop root", lambda: json_request(desktop_url, "/api/roots", DESKTOP_TOKEN))
                root_id = roots[0]["id"]
                until("download", lambda: (local_root / "report.txt").exists()
                      and (local_root / "image.png").exists())
                hits = until("desktop cloud index", lambda: json_request(
                    desktop_url, "/api/search", DESKTOP_TOKEN,
                    {"query": "cloudindexneedle", "mode": "keyword", "root_ids": [root_id]})["results"])
                assert hits[0]["document_id"].startswith("cloud-"), hits
                document = json_request(desktop_url, "/api/documents/" + hits[0]["document_id"], DESKTOP_TOKEN)
                assert "cloudindexneedle" in document["content"], document
                assert document["path"] == str(local_root / "report.txt"), document

                thumbnail = f"/api/roots/{root_id}/thumbnail?" + urllib.parse.urlencode({"path": "image.png"})

                def cloud_thumbnail():
                    headers, image = request(desktop_url, thumbnail, DESKTOP_TOKEN)
                    if headers.get("x-thumbnail-source") != "cloud":
                        return False
                    assert image[:8] == b"\x89PNG\r\n\x1a\n"
                    assert struct.unpack(">II", image[16:24]) == (256, 64)
                    return image

                first_thumbnail = until("cloud thumbnail", cloud_thumbnail)
                def concurrent_query(i):
                    if i % 2:
                        return json_request(sync_url, "/v1/index/search", SYNC_TOKEN,
                                            {"query": "cloudindexneedle"})["hits"][0]["title"] == "report.txt"
                    return cloud_thumbnail() == first_thumbnail
                with ThreadPoolExecutor(max_workers=6) as workers:
                    assert all(workers.map(concurrent_query, range(12)))
                # A client-side edit is immediately detected by metadata, even
                # before the next synchronization pass observes its new bytes.
                json_request(desktop_url, "/api/cloud/pause", DESKTOP_TOKEN, {"paused": True})
                time.sleep(1)
                (local_root / "image.png").write_bytes(png((80, 90, 100)))
                headers, image = request(desktop_url, thumbnail, DESKTOP_TOKEN)
                assert headers.get("x-thumbnail-source") == "local", headers
                assert struct.unpack(">II", image[16:24]) == (256, 64)
                assert image != first_thumbnail
                local_thumbnail = image
                json_request(desktop_url, "/api/cloud/pause", DESKTOP_TOKEN, {"paused": False})
                (local_root / "upload.txt").write_text("desktop upload", encoding="utf-8")
                json_request(desktop_url, "/api/cloud/sync", DESKTOP_TOKEN, {})
                until("upload", lambda: (server_root / "upload.txt").exists()
                      and (server_root / "upload.txt").read_text() == "desktop upload")
                until("image update", lambda: (server_root / "image.png").read_bytes()
                      == (local_root / "image.png").read_bytes())
                updated_thumbnail = until("updated cloud thumbnail", cloud_thumbnail)
                assert updated_thumbnail == local_thumbnail
                terminate(indexer)
                if managed:
                    def server_stopped():
                        with socket.socket() as client:
                            client.settimeout(1)
                            return client.connect_ex(("127.0.0.1", sync_port)) != 0
                    until("managed server exit", server_stopped, timeout=20)
                headers, image = request(desktop_url, thumbnail, DESKTOP_TOKEN)
                assert headers.get("x-thumbnail-source") == "local", headers
                assert struct.unpack(">II", image[16:24]) == (256, 64)
                assert image == updated_thumbnail
                print("CloudSync integration passed:", "anonymous pipes" if managed else "independent services")
            except BaseException:
                for log in logs:
                    print(f"\n--- {log.name} ---\n{log.read_text(errors='replace')[-12000:]}")
                raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--document-indexer", type=Path, required=True)
    parser.add_argument("--cloudsync", type=Path, required=True)
    parser.add_argument("--managed", action="store_true")
    args = parser.parse_args()
    run(args.document_indexer.resolve(), args.cloudsync.resolve(), args.managed)
