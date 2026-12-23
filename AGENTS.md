# Incuse local MCP

Read [BUSINESS.md](BUSINESS.md) before changing ledger or proposal semantics.
See [README.md](README.md) for supported commands. Keep release notes in [CHANGELOG.md](CHANGELOG.md).

- Route CLI commands in src/main.rs, stdio in src/mcp.rs, storage in src/backend,
  accounting in src/ledger.rs and proposals in src/proposal.rs.
- Run `make check` before committing. Keep packaging and checks under scripts/.
- Use only synthetic fixtures under tests/fixtures/. Pass an isolated temporary
  --home to every installer test. Never edit a live financial book or client config during tests.
