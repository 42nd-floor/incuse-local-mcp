.PHONY: check pack-mcpb smoke
check:
	cargo fmt --check
	python3 scripts/check_zero_network.py
	cargo clippy --locked --all-targets -- -D warnings
	cargo test --locked

pack-mcpb:
	python3 scripts/check_zero_network.py
	python3 scripts/pack_mcpb.py

smoke: pack-mcpb
	python3 scripts/smoke.py
