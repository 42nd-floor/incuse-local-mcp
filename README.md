# Incuse local MCP

Explore Incuse financial Spaces from a desktop MCP client. Ask for spending by
category, check loan balances or draft changes for review on your phone.
The server reads a local PFMD/1 snapshot. It never writes to the original ZIP
or database. An MCP host can share tool results with a remote model. Choose
a trusted client and review its permissions before opening personal data.

## Try it offline

Use a native executable or build with stable Rust, Cargo and a C compiler.
SQLite is bundled. The first build may download crates. Once the locked
dependencies are cached, run these commands from the checkout with no network.

```sh
cargo build --offline --locked
target/debug/incuse-local-mcp status --file tests/fixtures/PFM-sample-backup.zip
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_spaces"}}' | target/debug/incuse-local-mcp mcp --file tests/fixtures/PFM-sample-backup.zip
```

Look for **Sample book**, proposals disabled and zero pending files. The last
command prints one JSON-RPC response. The bundled fixture contains synthetic
transactions only. No account, credentials or application installation is required.

## Connect a desktop client

[Download the latest release](https://github.com/42nd-floor/incuse-local-mcp/releases/latest)
for macOS or Linux (arm64 or x86_64) or Windows (x86_64).

**Desktop extension** — Choose the `.mcpb` matching your operating system
and CPU. Open it in a client that accepts native desktop extensions, such as
Claude Desktop, and confirm Install after checking the publisher and access.
Cancel to leave your setup unchanged. Make the backup available offline in
your [synced folder](#choose-the-backup-folder), then ask “Which Spaces can you see?” Remove the extension
from the client to disconnect it. Client policy and OS signing requirements
can block unsigned packages.

**CLI** — Extract the executable to a local folder. On Windows use
`incuse-local-mcp.exe`. For example, preview a Codex registration, apply it
and inspect the snippet.

```sh
incuse-local-mcp install --agent codex
incuse-local-mcp install --agent codex --yes
incuse-local-mcp print-config codex
incuse-local-mcp uninstall --agent codex --dry-run
```

Use `--agent all` (default) or one of the following names. Client availability
depends on the platform. Restart the host after applying changes.

| Client | Registration relative to your home |
| --- | --- |
| `claude-desktop` | APP/Claude/claude_desktop_config.json |
| `claude-code` | .claude.json |
| `codex` | .codex/config.toml |
| `antigravity` | .gemini/antigravity/mcp_config.json |
| `cursor` | .cursor/mcp.json |
| `vscode` | APP/Code/User/mcp.json |

APP is `Library/Application Support` on macOS, `AppData/Roaming` on Windows
and `.config` on Linux. JSON files must be valid JSON. The installer preserves
neighboring entries and uses `toml_edit` to retain Codex comments. Keep diff
previews private because reformatted lines can contain existing settings.
Only `--yes` applies changes. Uninstall removes the server entry and keeps the
executable. Each config is replaced separately.

The default install copies the executable under `~/.incuse-local-mcp/bin`.
Set `--dir PATH` or `INCUSE_LOCAL_MCP_INSTALL_DIR` to choose another installation
root, or `--binary PATH` to register an existing executable without copying it.
The runtime checks `INCUSE_LOCAL_MCP_HOME`, then the parent of the running
`bin/` with a regular `.incuse-local-mcp-install` marker, then the default.
For isolated previews, use `--home DIR --os macos|windows|linux`. Specify the
target's `--binary` path when simulating another operating system.

## Choose the backup folder

The phone app saves backups to a folder and your computer's sync client
brings them here. Proposals return through `Proposals/` in the same folder.
The server itself only reads and writes local files.

| Phone | Folder on this computer |
| --- | --- |
| iPhone | iCloud Drive, found on macOS and Windows (including WSL) |
| Android | The folder linked in Incuse settings, synced by Google Drive, Syncthing, Nextcloud, Dropbox or OneDrive |

On Android the folder must sync both ways. If the system folder picker does not
offer your cloud app, use a folder sync app on the phone.
Name the synced folder `Incuse` and it is usually found without setup. Check:

```sh
incuse-local-mcp doctor
```

It lists each folder, the one in use, its latest backup, Space names and
pending proposals. It prints no amounts. In a client, ask “Which sync folder
are you using?” If your folder is missing or the wrong one is active, choose it:

```sh
incuse-local-mcp configure --backup-dir "/path/to/Incuse"
```

Pick the folder that contains the backups or their `Backups` subfolder, not
`Backups` itself. Every client on this computer uses the choice, including the
desktop extension. To return to automatic search, remove `backupDir` from
`~/.config/incuse/mcp.json` (`%APPDATA%\Incuse\mcp.json` on Windows).

### Order of precedence

1. `--backup-dir DIR` on `mcp`, `status` or `doctor` (`--dir` still works)
2. `INCUSE_BACKUP_DIR`, then the earlier `INCUSE_SYNC_DIR`
3. The folder saved by `configure` or `install --backup-dir DIR --yes`
4. Automatic search

If a folder chosen in steps 1–3 is unavailable, the server reports an error. It does
not switch to another folder, because that could send proposals to another phone.

Automatic search covers these places. HOME is your home directory.

| Provider | Searched for `Incuse` |
| --- | --- |
| iCloud Drive | The app's container and `iCloudDrive` |
| Google Drive | `HOME/Library/CloudStorage/GoogleDrive-*`, `HOME/Google Drive`, `HOME/GoogleDrive`, local drive letters on Windows. My Drive is recognized in ten languages |
| Dropbox, OneDrive, Nextcloud | `HOME/NAME*` and `HOME/Library/CloudStorage/NAME*` |
| Other sync tools | `HOME/Incuse`, `HOME/Sync`, `HOME/Syncthing` and `$XDG_DATA_HOME/incuse/backups` on Linux |

- With several folders, the one whose latest backup has the newest `createdAt` is
  used. On a tie the order of the table decides. Choose a folder explicitly if
  two phones keep different books.
- Within a folder, ZIPs at the root and in `Backups/` are tried by file time,
  newest first. A partial or invalid sync falls back to an older verified archive.
- `--file` reads one immutable ZIP or a standalone SQLite export without a WAL
  or rollback journal. A plain SQLite filename uses the ID `file`. Proposals
  then require `--proposals-dir DIR` and a real book UUID, from the ZIP or a
  `book_<uuid>.sqlite` filename.
- The first Space is the default. Override with `--space` or the per-call
  `space` name or UUID. The server requires an unambiguous selection.

## Ask about a Space

Start with `mcp` or pipe requests without a subcommand. Interactive execution
without arguments prints help. Use `--help`, `-V` or `-v` for diagnostics on
stderr. The transport supports newline JSON-RPC 2.0 and Content-Length frames
up to 1 MiB, with protocol versions 2025-03-26 and 2024-11-05.

| Tool | Arguments and result |
| --- | --- |
| `list_spaces` | All names and UUIDs |
| `list_sync_sources` | Sync folders, the active one, latest backups and pending proposals. Account addresses are shortened |
| `space_overview` | Selected Space and balances. Direct writes are always disabled |
| `account_balances` | Optional exclusive `before` timestamp and `limit` |
| `period_totals` | Inclusive `from` and `through` ledger dates in YYYY-MM-DD |
| `spending_by_category` | Same dates, optional `limit`, grouped by root category |
| `history_search` | Same dates, nonempty `query`, optional `limit`. Use numeric `entryId` for edits |
| `loan_balances` | Owed to you, owed by you and net, separate from assets |
| `net_worth_series` | `before` array of 1–12 exclusive ISO timestamps in request order |

Limits default to 8, range 1–12. Timestamps include seconds and an explicit
offset. Only booked postings affect totals. Type 0 corrections affect balances,
uncategorized expenses and income also affect flows, and refunds reduce
spending. Conversion uses exact integer fractions, the most recent shared
quote day up to seven days back, and one final rounding per result. Missing
rates set `incomplete`. Check this flag before using a partial total.
Current values depend on today's rates. The sample's rates expire.

## Draft changes

A sync root enables proposal files in `Proposals/`. Each successful call creates
a new UUID. Avoid blind retries. The server validates the full batch, syncs a
hidden temporary file and atomically renames it to `mcp-<uuid>.json` (v1,
maximum 256 KiB). These files contain financial data in plain JSON. A compatible
phone app must receive and approve them. A successful response means queued.

Examples of tool arguments for the synthetic Space follow.

```json
{"items":[{"kind":"expense","amount":"45.00","account":"Cash","category":"Eating out > Coffee","tags":["Work"],"note":"Flat white","occurredAt":"2026-12-23T14:30:00+01:00"}]}
```

- `propose_create` takes 1–50 items. Supply a positive decimal `amount` or
  integer `amountMinor`. Reference active accounts and categories by ID or
  unique name. Use existing tags. Income uses an income category. Expense
  and refund use an expense category. Transfers need a distinct `toAccount`.
  Lend, borrow, repay and collect use `person` for the counterparty. Supply
  `toAmount` across currencies. Use lowercase kind names. The timestamp
  determines `tzOffsetMin` (±1080 minutes). Use ±840 or less for clients
  with stricter offset limits.
- `propose_edit` takes one booked or pending entry, for example
  `{"entryId":32,"patch":{"amount":"18.50","note":"Coffee"}}`. The patch
  supports `occurredAt`, `clearCategory` and the bulk fields. Amounts are
  positive magnitudes. The prior posting in `expectedBefore` retains its sign.
- `propose_bulk_edit` accepts 1–200 distinct IDs, for example
  `{"entryIds":[7,21],"patch":{"account":"Cash","addTags":["Work"]}}`.
  Regular asset expenses and income support `category`, `addTags`, `removeTags`
  and moves to an account with matching currency and precision. Each entry
  carries its own prior state for conflict detection.

## Verify the zero-network guarantee

The server implements local files and stdio only. Cloud sync runs in a
separate process managed by the OS or provider. Accessing a placeholder can
trigger a download by that provider. Keep backups local to avoid this.
The dependency gate checks a [denylist](scripts/network-denylist.txt) across the
normal graph and Cargo.lock. `cargo test` and `doctor` repeat the lockfile check.
A crate scan alone cannot prove absence of all network behavior. For enforced
isolation, run under a network-denying policy.

```sh
cargo tree --locked --edges normal
python3 scripts/check_zero_network.py
otool -L target/release/incuse-local-mcp  # macOS
ldd target/release/incuse-local-mcp       # Linux
sandbox-exec -p '(version 1)(allow default)(deny network*)' target/release/incuse-local-mcp status --file tests/fixtures/PFM-sample-backup.zip
```

ZIP admission checks the manifest, book SHA-256, CRC, size and ratio limits
(2 GiB total, 1000× per member), table layout and PFMD headers. Checksums
detect corruption. Only open backups from trusted sources. Private staging
directories (0700 on Unix) are removed on reload and clean EOF.

## Build and test

With Python 3.9+, Make and stable Rust with rustfmt and Clippy, run
`make check`, `make pack-mcpb` or `make smoke`. Packaging writes to `dist/`.
The [bundle manifest](https://github.com/anthropics/mcpb/blob/main/MANIFEST.md)
uses version 0.3. The tag workflow targets macOS and Linux on arm64 and
x86_64, plus Windows x86_64. It produces CLI archives, extensions,
SHA256SUMS and GitHub build provenance. Verify downloaded artifacts with
`gh attestation verify FILE --repo 42nd-floor/incuse-local-mcp`.

`cargo test --test parity_with_pfmcore` compares the checked-in synthetic
Swift responses at a fixed clock, matching random session references by
identity. Tests require no Swift installation. To capture a new baseline
in an empty fixture directory, use `python3 scripts/capture_golden.py PATH_TO_DEBUG_PFMDATABASETOOL`.
Review clock-dependent results when refreshing the fixture.

[MIT license](LICENSE) · [Business rules](BUSINESS.md) · [Changes](CHANGELOG.md)

Made by [Aleksey Strelkov](https://alekseystrelkov.com) at [42nd Floor](https://42nd-floor.com).
