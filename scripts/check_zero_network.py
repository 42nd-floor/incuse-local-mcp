"""Check both active normal dependencies and every locked target/feature."""
from pathlib import Path
import re
import subprocess

blocked = set("""
reqwest hyper ureq curl curl-sys h2 rustls native-tls openssl openssl-sys
tokio-tungstenite tungstenite http http-body hyper-util hyper-tls hyper-rustls
tokio-rustls tokio-native-tls socket2 mio quinn reqwest-middleware surf isahc
attohttpc minreq tiny_http async-net async-tungstenite tokio axum tonic web-sys
""".split())
tree = subprocess.check_output(
    ["cargo", "tree", "--edges", "normal", "--locked", "--prefix", "none",
     "--format", "{p}"], text=True
)
active = {line.split()[0] for line in tree.splitlines() if line}
locked = set(re.findall(r'^name = "([^"]+)"', Path("Cargo.lock").read_text(), re.M))
for scope, crates in [("default dependency graph", active), ("Cargo.lock", locked)]:
    hits = sorted(blocked & crates)
    if hits:
        raise SystemExit(f"Network dependency in {scope}: {', '.join(hits)}")
    print(f"{scope}: {len(crates)} packages, 0 denied crates")
