"""Exercise the unpacked native server over stdio in a disposable sync root."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import uuid
import zipfile


FIXTURES = Path("tests/fixtures")
SAMPLE = FIXTURES / "PFM-sample-backup.zip"
GOLDEN = json.loads((FIXTURES / "golden_reads.json").read_text())


def keys(obj, fields):
    assert set(obj) == set(fields.split()), obj


def envelopes(folder, book):
    files = list(folder.iterdir())
    assert len(files) == 3, files
    operations = {}
    for file in files:
        assert file.stat().st_size <= 256 * 1024
        obj = json.loads(file.read_bytes())
        keys(obj, "schemaVersion envelopeId createdAt producer bookId bookName operation create edit bulkEdit")
        assert file.name == f"mcp-{uuid.UUID(obj['envelopeId'])}.json"
        assert obj["schemaVersion"] == 1 and obj["bookId"] == book["id"]
        assert obj["bookName"] == book["name"] and obj["createdAt"].endswith("Z")
        assert obj["producer"].startswith("incuse-local-mcp/")
        op = obj["operation"]
        assert all(obj[k] is None for k in {"create", "edit", "bulkEdit"} - {op})
        operations[op] = obj[op]
    create, edit, bulk = (operations[k] for k in ("create", "edit", "bulkEdit"))
    keys(create[0], "clientRef kind amountMinor currency accountId accountName toAccountId "
         "toAccountName toAmountMinor toCurrency categoryId categoryPath personAccountId "
         "personName tags note occurredAt tzOffsetMin")
    assert create[0]["amountMinor"] == 4500 and create[0]["tzOffsetMin"] == 60
    assert create[0]["categoryPath"] == "Eating out > Coffee"
    assert create[0]["accountName"] == "Cash" and create[0]["tags"] == ["Work"]
    keys(edit, "entryId expectedBefore patch")
    before = dict(entryId=32, txType=1, status=0, accountId=1, amountMinor=-1600,
                  currency="PLN", toAccountId=None, toAmountMinor=None, categoryId=5,
                  categoryPath="Eating out > Coffee", tagNames=["Weekend"],
                  note="Flat white, croissant", effectiveDay=20261114)
    assert edit["expectedBefore"] == before
    shared = "categoryId categoryPath accountId addTags removeTags"
    keys(edit["patch"], shared + " amountMinor clearCategory note occurredAt tzOffsetMin")
    assert edit["patch"]["note"] == "Café" and edit["patch"]["amountMinor"] == 1850
    keys(bulk, "entries patch")
    keys(bulk["patch"], shared)
    assert bulk["patch"]["accountId"] == 2
    assert [r["entryId"] for r in bulk["entries"]] == [21, 7]
    for row in bulk["entries"]:
        keys(row, "entryId expectedBefore")
        assert set(row["expectedBefore"]) == set(before)
        assert row["entryId"] == row["expectedBefore"]["entryId"]


def exercise(binary, root, env):
    backups = root / "Backups"
    backups.mkdir(parents=True)
    source = backups / SAMPLE.name
    shutil.copyfile(SAMPLE, source)
    digest = hashlib.sha256(source.read_bytes()).digest()
    process = subprocess.Popen([binary, "mcp", "--dir", root], env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    counter = 0

    def rpc(method, params=None, framed=False):
        nonlocal counter
        counter += 1
        data = json.dumps(dict(id=counter, method=method, params=params or {},
                               jsonrpc="2.0"), ensure_ascii=False).encode()
        frame = f"Content-Length: {len(data)}\r\n\r\n".encode()+data if framed else data+b"\n"
        process.stdin.write(frame)
        process.stdin.flush()
        first = process.stdout.readline()
        if framed:
            assert first.startswith(b"Content-Length: ") and process.stdout.readline() == b"\r\n"
            first = process.stdout.read(int(first.split(b":")[1]))
        resp = json.loads(first)
        assert resp["id"] == counter, resp
        return resp["result"]

    def call(name, args, framed=False):
        result = rpc("tools/call", dict(name=name, arguments=args), framed)
        assert not result.get("isError"), result
        return json.loads(result["content"][0]["text"])

    try:
        for version in ("2024-11-05", "2025-03-26"):
            assert rpc("initialize", {"protocolVersion": version}, True)["protocolVersion"] == version
        process.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        assert rpc("ping") == {}
        tools = rpc("tools/list")["tools"]
        assert len(tools) == 12
        for tool in tools:
            read = not tool["name"].startswith("propose")
            assert tool["annotations"] == dict(readOnlyHint=read, idempotentHint=read,
                                              destructiveHint=False, openWorldHint=False)
        results = {r["name"]: call(r["name"], r["arguments"]) for r in GOLDEN[:8]}
        book = results["list_spaces"][0]
        assert results["period_totals"] == GOLDEN[3]["expected"]
        ids = [r["entryId"] for r in results["history_search"]["entries"]]
        assert ids == [32, 21, 18, 7]
        call("propose_create", {"space": book["name"], "items": [dict(
            kind="expense", amount="45.00", account="Cash", currency="PLN",
            category="Coffee", occurredAt="2026-12-23T14:30:00+01:00", tags=["work"])]})
        call("propose_edit", {"space": book["id"], "entryId": ids[0],
                              "patch": {"note": "Café", "amount": "18.50"}}, True)
        call("propose_bulk_edit", {"entryIds": [ids[1], ids[3]], "patch": {"account": 2}})
        envelopes(root / "Proposals", book)
        sync, = call("list_sync_sources", {})["sources"]
        assert sync["active"] and sync["pendingProposals"] == 3, sync
        doctor = subprocess.check_output([binary, "doctor", "--backup-dir", root], env=env)
        assert b"0 network crates" in doctor and b"Sample book" in doctor
        assert hashlib.sha256(source.read_bytes()).digest() == digest
        assert b"Pending: 3" in subprocess.check_output([binary, "status", "--dir", root], env=env)

        # First reject an incomplete sync, then reload a two-Space deflated ZIP.
        new = root / "new.zip"
        stamp = source.stat().st_mtime + 10
        new.write_bytes(b"partial")
        os.utime(new, (stamp, stamp))
        assert call("list_spaces", {}) == [book]
        with zipfile.ZipFile(source) as src, zipfile.ZipFile(new, "w", zipfile.ZIP_DEFLATED) as dst:
            manifest = json.loads(src.read("manifest.json"))
            first = manifest["books"][0]
            raw = src.read("book_" + first["uuid"] + ".sqlite")
            second = dict(first, uuid=str(uuid.uuid4()))
            manifest["books"].append(second)
            for entry in manifest["books"]:
                dst.writestr("book_" + entry["uuid"] + ".sqlite", raw)
            dst.writestr("manifest.json", json.dumps(manifest))
        os.utime(new, (stamp, stamp))
        assert len(call("list_spaces", {})) == 2
        assert call("space_overview", {"space": second["uuid"]})["id"] == second["uuid"]
    finally:
        process.stdin.close()
        assert process.wait(timeout=10) == 0
        assert not process.stdout.read()
    auto = subprocess.check_output([binary, "--file", source], env=env,
        input=b'{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n')
    assert len(json.loads(auto)["result"]["tools"]) == 9
    print("PASS: mixed framing, 8 reads, 3 v1 envelopes, unchanged ZIP, reload, EOF")


def main():
    package = Path(sys.argv[1]) if len(sys.argv) > 1 else next(Path("dist").glob("*.mcpb"))
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        with zipfile.ZipFile(package) as bundle:
            manifest = json.loads(bundle.read("manifest.json"))
            assert manifest["manifest_version"] == "0.3"
            assert struct.unpack(">II", bundle.read("icon.png")[16:24]) == (512, 512)
            server = manifest["server"]
            entry = server["entry_point"]
            assert server["type"] == "binary"
            assert server["mcp_config"] == {"command": "${__dirname}/"+entry, "args": ["mcp"]}
            mode = (bundle.getinfo(entry).external_attr >> 16) & 0o777
            assert mode == 0o755
            binary = Path(bundle.extract(entry, root))
            binary.chmod(mode)
        stage = root / "scratch"
        stage.mkdir()
        env = dict(os.environ, TMPDIR=str(stage), TEMP=str(stage), TMP=str(stage))
        exercise(binary, root / "mock iCloud", env)
        assert not list(stage.glob("incuse-*"))


if __name__ == "__main__":
    main()
