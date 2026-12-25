"""Check both active normal dependencies and every locked target/feature."""
from pathlib import Path
import re
import subprocess

blocked = [n.replace("_", "-") for n in
           Path("scripts/network-denylist.txt").read_text().split()]


def denied(crate):
    """Same rule as src/network.rs: the crate itself or its family, like hyper-util."""
    crate = crate.replace("_", "-")
    return any(crate == n or crate.startswith(n + "-") for n in blocked)


tree = subprocess.check_output(
    ["cargo", "tree", "--edges", "normal", "--locked", "--prefix", "none",
     "--format", "{p}"], text=True
)
active = {line.split()[0] for line in tree.splitlines() if line}
locked = set(re.findall(r'^name = "([^"]+)"', Path("Cargo.lock").read_text(), re.M))
for scope, crates in [("default dependency graph", active), ("Cargo.lock", locked)]:
    hits = sorted(filter(denied, crates))
    if hits:
        raise SystemExit(f"Network dependency in {scope}: {', '.join(hits)}")
    print(f"{scope}: {len(crates)} packages, 0 denied crates")
