"""Capture from the debug Swift tool. Run only on a fresh synthetic fixture directory."""
import json
from pathlib import Path
import subprocess
import sys

folder = Path("tests/fixtures")
archive = folder / "PFM-sample-backup.zip"
golden = folder / "golden_reads.json"
if golden.exists():
    sys.exit("Move existing fixtures aside first")
if not archive.exists():
    subprocess.run([sys.argv[1], "sample-zip", archive.resolve()], check=True)
days = {"from": "2026-09-01", "through": "2026-11-30"}
times = [f"2026-{month:02}-01T00:00:00Z" for month in (12, 9, 10, 11)]
calls = [
    ("list_spaces", {}), ("space_overview", {}),
    ("account_balances", {"before": times[0]}),
    ("period_totals", days), ("spending_by_category", dict(days, limit=12)),
    ("history_search", dict(days, query="coffee")),
    ("loan_balances", {}), ("net_worth_series", {"before": times}),
    ("history_search", dict(days, query="taxi")),
    ("history_search", dict(days, query="savings")),
    ("history_search", dict(days, query="deposit")),
    ("history_search", dict(days, query="work")),
    ("period_totals", {"from": "2026-11-01", "through": "2026-11-30"}),
]
frames = [json.dumps({"id": i, "method": "tools/call", "jsonrpc": "2.0",
                      "params": {"name": name, "arguments": args}})
          for i, (name, args) in enumerate(calls)]
out = subprocess.check_output([sys.argv[1], "mcp", archive.resolve()],
                              input="\n".join(frames)+"\n", text=True)
results = []
for i, line in enumerate(out.splitlines()):
    reply = json.loads(line)
    assert reply["id"] == i and not reply["result"].get("isError"), reply
    results.append(dict(name=calls[i][0], arguments=calls[i][1],
                        expected=json.loads(reply["result"]["content"][0]["text"])))
assert len(results) == len(calls)
golden.write_text(json.dumps(results, indent=2, sort_keys=True)+"\n")
