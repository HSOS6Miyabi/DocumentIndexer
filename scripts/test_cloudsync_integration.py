"""Exercise the real CloudSync server, sync agent and DocumentIndexer processes."""
import argparse
import contextlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
import random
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


def png(rgb, width=512, height=128, pixels=None):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    if pixels is None:
        pixels = bytes(rgb) * width * height
    stride = width * 3
    pixels = b"".join(b"\0" + pixels[i:i + stride] for i in range(0, len(pixels), stride))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(pixels))
            + chunk(b"IEND", b""))


def terminate(process, tree=True):
    if process.poll() is None:
        if os.name == "nt" and tree:
            subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           timeout=20, check=False)
        if process.poll() is None:
            process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


@contextlib.contextmanager
def managed_server_exit(parent, executable):
    """Wait for the actual child process on Windows, including handle release."""
    if os.name != "nt":
        yield
        return

    import ctypes
    from ctypes import wintypes

    query = (
        f"Get-CimInstance Win32_Process -Filter 'ParentProcessId = {parent.pid}' | "
        f"Where-Object {{ $_.Name -eq '{executable.name.replace(chr(39), chr(39) * 2)}' }} | "
        "ForEach-Object { $_.ProcessId }"
    )
    children = subprocess.check_output(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", query],
        text=True, timeout=20,
    ).split()
    assert len(children) == 1, children

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.WaitForSingleObject.restype = wintypes.DWORD
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.CloseHandle.restype = wintypes.BOOL
    handle = kernel.OpenProcess(0x00100000, False, int(children[0]))
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
        result = kernel.WaitForSingleObject(handle, 20000)
        if result == 0xFFFFFFFF:
            raise ctypes.WinError(ctypes.get_last_error())
        assert result == 0, f"Managed CloudSync server did not exit: {result}"
    finally:
        kernel.CloseHandle(handle)


def run(document_indexer, cloudsync, managed=False, pipe_only=False, attached=False):
    with tempfile.TemporaryDirectory(prefix="cloudsync-document-indexer-") as temporary:
        directory = Path(temporary).resolve()
        server_root = directory / "server-files"
        local_root = directory / "desktop-files"
        server_root.mkdir()
        local_root.mkdir()
        (server_root / "report.txt").write_text("cloudindexneedle project report", encoding="utf-8")
        (server_root / "image.png").write_bytes(png((10, 20, 30)))
        (server_root / "large-image.png").write_bytes(
            png(None, 256, 256, random.Random(2026).randbytes(256 * 256 * 3))
        )
        large_text = "bulktransferneedle\n" + ("長い資料を検索するための文章です。\n" * 4000)
        (server_root / "large.txt").write_text(large_text, encoding="utf-8")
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
        env["DOCUMENT_INDEXER_WINDOWS_THUMBNAILS"] = "0"
        if attached:
            env["DOCUMENT_INDEXER_THUMBNAIL_STORAGE"] = "xattr"

        def attached_image(path, cloud=False):
            name = "documentindexer." + ("cloud-thumbnail" if cloud else "thumbnail")
            if os.name == "nt":
                record = Path(str(path) + ":" + name).read_bytes()
            else:
                record = os.getxattr(path, "user." + name)
            assert record.startswith(b"DITHUMB1") and len(record) > 73
            return record[73:]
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
                        "DOCUMENT_INDEXER_CLOUDSYNC_SHARED_MEMORY": "0" if pipe_only else "1",
                    })
                indexer = start("index", document_indexer,
                                ["serve", "--listen", f"127.0.0.1:{index_port}",
                                 "--data-dir", str(directory / "index-state")], index_env)
                until("server index", lambda: json_request(index_url, "/api/status", INDEX_TOKEN)["documents"] >= 1)
                if managed:
                    status = json_request(index_url, "/api/cloud/status", INDEX_TOKEN)
                    assert status["mode"] == "server" and status["transport"] == "pipe", status
                    assert status["shared_memory"] == (not pipe_only), status
                else:
                    sync_server = start("sync", cloudsync,
                          ["server", "--root", str(server_root), "--state", str(directory / "sync-state"),
                           "--listen", f"127.0.0.1:{sync_port}", "--interval", "1"],
                          {"CLOUDSYNC_TOKEN": SYNC_TOKEN, "CLOUDSYNC_DOCUMENT_INDEXER_URL": index_url,
                           "CLOUDSYNC_DOCUMENT_INDEXER_TOKEN": INDEX_TOKEN})
                until("cloud search", lambda: json_request(sync_url, "/v1/index/search", SYNC_TOKEN,
                                                           {"query": "cloudindexneedle"})["hits"])
                hit = until("large document index", lambda: json_request(
                    sync_url, "/v1/index/search", SYNC_TOKEN, {"query": "bulktransferneedle"})["hits"])[0]
                query = {key: hit[key] for key in ("path", "modified", "size", "hash")}
                query.update({"offset": 0, "limit": 50000})
                large_document_url = "/v1/index/document?" + urllib.parse.urlencode(query)
                large_page = json_request(sync_url, large_document_url, SYNC_TOKEN)
                assert "bulktransferneedle" in large_page["content"]
                assert len(large_page["content"].encode("utf-8")) > 64 * 1024
                image_stat = (server_root / "large-image.png").stat()
                large_image_url = "/v1/thumbnail?" + urllib.parse.urlencode({
                    "path": "large-image.png", "modified": str(image_stat.st_mtime_ns),
                    "size": image_stat.st_size,
                })
                large_image = until("large thumbnail", lambda: request(sync_url, large_image_url, SYNC_TOKEN)[1])
                assert len(large_image) > 64 * 1024
                assert struct.unpack(">II", large_image[16:24]) == (256, 256)
                def bulk_query(i):
                    if i % 2:
                        return json_request(sync_url, large_document_url, SYNC_TOKEN) == large_page
                    return request(sync_url, large_image_url, SYNC_TOKEN)[1] == large_image
                with ThreadPoolExecutor(max_workers=6) as workers:
                    assert all(workers.map(bulk_query, range(18)))
                if managed:
                    stats = json_request(index_url, "/api/cloud/status", INDEX_TOKEN)["ipc"]
                    assert stats["inline_responses"] > 0, stats
                    if pipe_only:
                        assert stats["shared_responses"] == 0 and stats["shared_bytes"] == 0, stats
                    else:
                        assert stats["shared_responses"] >= 2 and stats["shared_bytes"] >= 128 * 1024, stats
                    print("IPC response counts:", stats)
                desktop_args = ["serve", "--listen", f"127.0.0.1:{desktop_port}", "--data-dir", str(desktop_data)]
                desktop_env = {
                    "DOCUMENT_INDEXER_TOKEN": DESKTOP_TOKEN,
                    "DOCUMENT_INDEXER_CLOUDSYNC_EXECUTABLE": str(cloudsync),
                    "DOCUMENT_INDEXER_CLOUDSYNC_ROOT": str(local_root),
                    "DOCUMENT_INDEXER_CLOUDSYNC_URL": sync_url,
                    "CLOUDSYNC_TOKEN": SYNC_TOKEN,
                }
                desktop = start("desktop", document_indexer, desktop_args, desktop_env)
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
                assert Path(document["path"]).resolve() == (local_root / "report.txt").resolve(), document

                thumbnail = f"/api/roots/{root_id}/thumbnail?" + urllib.parse.urlencode({"path": "image.png"})

                def cloud_thumbnail():
                    headers, image = request(desktop_url, thumbnail, DESKTOP_TOKEN)
                    if headers.get("x-thumbnail-source") != "cloud":
                        return False
                    assert image[:8] == b"\x89PNG\r\n\x1a\n"
                    assert struct.unpack(">II", image[16:24]) == (256, 64)
                    return image

                source_stat = (server_root / "image.png").stat()
                local_stat = (local_root / "image.png").stat()
                first_thumbnail = until("cloud thumbnail", cloud_thumbnail)
                if attached:
                    assert attached_image(server_root / "image.png") == first_thumbnail
                    assert attached_image(local_root / "image.png", cloud=True) == first_thumbnail
                    assert (server_root / "image.png").stat().st_mtime_ns == source_stat.st_mtime_ns
                    assert (local_root / "image.png").stat().st_mtime_ns == local_stat.st_mtime_ns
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
                # Closing the parent alone must also stop its managed server.
                if managed:
                    with managed_server_exit(indexer, cloudsync):
                        terminate(indexer, tree=False)
                else:
                    terminate(indexer, tree=False)
                    terminate(sync_server)
                if managed:
                    def server_stopped():
                        with socket.socket() as client:
                            client.settimeout(1)
                            return client.connect_ex(("127.0.0.1", sync_port)) != 0
                    until("managed server exit", server_stopped, timeout=20)
                headers, image = request(desktop_url, thumbnail, DESKTOP_TOKEN)
                assert headers.get("x-thumbnail-source") == "cloud", headers
                assert struct.unpack(">II", image[16:24]) == (256, 64)
                assert image == updated_thumbnail
                headers, image = request(desktop_url, thumbnail + "&local_only=true", DESKTOP_TOKEN)
                assert headers.get("x-thumbnail-source") == "local", headers
                assert image == updated_thumbnail
                # Restart the desktop with no reachable server. A cloud-sourced
                # result now requires the validated persistent client cache.
                terminate(desktop)
                desktop = start("desktop-restart", document_indexer, desktop_args, desktop_env)
                assert until("offline persistent cloud thumbnail", cloud_thumbnail) == updated_thumbnail
                headers, image = request(desktop_url, thumbnail + "&local_only=true", DESKTOP_TOKEN)
                assert headers.get("x-thumbnail-source") == "local", headers
                assert image == updated_thumbnail
                if attached:
                    assert attached_image(local_root / "image.png", cloud=True) == updated_thumbnail
                    assert attached_image(local_root / "image.png") == updated_thumbnail
                mode = ("pipes only" if pipe_only else "shared memory and pipes") if managed else "independent services"
                print("CloudSync integration passed:", mode, "attached cache" if attached else "SQLite cache")
            except BaseException:
                for log in logs:
                    print(f"\n--- {log.name} ---\n{log.read_text(errors='replace')[-12000:]}")
                raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--document-indexer", type=Path, required=True)
    parser.add_argument("--cloudsync", type=Path, required=True)
    parser.add_argument("--managed", action="store_true")
    parser.add_argument("--pipe-only", action="store_true")
    parser.add_argument("--attached", action="store_true")
    args = parser.parse_args()
    if args.pipe_only and not args.managed:
        parser.error("--pipe-only requires --managed")
    run(args.document_indexer.resolve(), args.cloudsync.resolve(), args.managed, args.pipe_only, args.attached)
