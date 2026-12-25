# Changelog

## 0.2.0 - 2026-12-25

- Find backups in Google Drive, Dropbox, OneDrive, Nextcloud and Syncthing folders
  as well as iCloud Drive, for Incuse on Android and iPhone.
- Use the folder with the most recently created backup and return proposals to it.
- Choose a folder with `--backup-dir`, `INCUSE_BACKUP_DIR`, `configure` or `install --backup-dir`.
  An unavailable chosen folder is an error. `--dir` and `INCUSE_SYNC_DIR` still work.
- Check folders, pending proposals and network dependencies with `doctor`, or ask a
  client through the read-only `list_sync_sources` tool.
- Skip network drives when searching Windows drive letters.

## 0.1.0 - 2026-12-23

- Explore validated PFMD/1 snapshots with eight read-only MCP tools over stdio.
- Queue create, edit and bulk edit proposals for iPhone review without changing the backup.
- Preview registration changes for six desktop clients before applying them.
- Download native CLI archives and desktop extensions for macOS and Linux
  (arm64 and x86_64) and Windows (x86_64) with SHA-256 checksums and build provenance.
