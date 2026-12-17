# vied

A terminal text editor with Vim key bindings and grammar, written in async Rust.

vied is at an early stage. It edits files with Vim's Normal, Insert, Replace, and Visual modes,
operators, motions, text objects, counts, registers (including the system clipboard), macros,
marks, the jump and change lists, and an undo tree. It saves files safely, notices when
another program changes them, and journals every edit for crash recovery. The rest of the
planned features are described in the
[implementation plan](plans/implementation_plan_2026-12-16.md).

## Usage

```
vied [OPTIONS] [FILE]...
```

| Option | Meaning |
|--------|---------|
| `-R` | Read-only: set `readonly` for every file, so writing needs `!` (as `vim -R`) |
| `-b` | Binary: read and write every file byte for byte (as `vim -b`) |
| `-r` | Recovery: list the recovery data and exit; with files, recover the first (as `vim -r`) |
| `--clean` | Start without reading the configuration file |
| `--log-level LEVEL` | Log level: `error`, `warn`, `info`, `debug`, or `trace` |

Files are opened in buffers; the first is shown. These ex commands work so far: `:w`, `:w!`,
`:w {file}`, `:wq`, `:x`, `:e`, `:e!`, `:e {file}`, `:recover`, `:q`, `:q!`, and `:qa`, plus
`ZZ` and `ZQ`.

### Saving and changes made by others

A file is written to a temporary file in its directory, synced, and renamed over the original,
which keeps its permissions; if anything fails, the original is left as it was. Files with
several hard links, or in a directory vied may not write to, are written in place after a
backup copy is made; if that write fails, the original is restored from the backup.

When another program changes an open file, vied notices when the terminal regains focus or when
the file system reports the change. With `autoread` (on by default) an unchanged buffer is read
again; otherwise vied asks whether to keep the buffer or load the file (Vim's W11 and W12).
`:w` refuses to overwrite a file that changed since it was read; `:w!` writes anyway.

### Crash recovery

Every change to a buffer is appended to a journal as soon as it is made, and the journal is
flushed to disk after one second without edits (`[files] journal_sync_ms` in the
configuration file). If vied is killed, crashes, or loses its terminal, the next `vied FILE`
finds the recovery data and asks whether to recover it, delete it, or open the file without
recovering. The question says whether every edit was kept and warns if the file changed since.
If another vied is editing the file, it offers to open it read-only, edit it anyway, or quit.
`vied -r` lists the recovery data, and `vied -r FILE` or `:recover` recovers without asking.

Recovery data lives in `$XDG_STATE_HOME/vied/recovery/`, never next to the file. Files in
temporary and shared-memory directories (`/tmp`, `/var/tmp`, `$TMPDIR`, `/dev/shm`,
`/run/user`, also when reached through a symbolic link) often hold secrets, so their recovery
data stays in `$XDG_RUNTIME_DIR`, which is cleared on reboot; where there is no runtime
directory (macOS), recovery is off for them. The list can be replaced with `[persist] skip`.
Saving a file or discarding its changes removes its recovery data, and so does quitting
normally. When edits cannot be protected (a full disk, for example), the status line shows
`[unprotected]` and a warning repeats at most once a minute.

## Differences from Vim

- `hidden` and `autoread` are on by default, as in Neovim.
- A file whose first 8 KiB contain a NUL byte is opened with `binary` set, and a message says
  so.
- A buffer emptied by editing is written as an empty file. Vim writes a single line break when
  the buffer still has one empty line (after `x` on a one-character file, for example), and an
  empty file only after all lines were deleted.
- `=` gives each line the indent of the line above the region, as `autoindent` would. Vim uses
  C-indenting when `equalprg` and `indentexpr` are empty.
- The undo message gives the age of a change in seconds. Vim shows the time of day for changes
  older than 100 seconds.
- There are no swap files. Recovery data is a snapshot plus a journal of edits, kept in the
  state directory rather than next to the file, written from the first change rather than when
  the file is opened, and only for buffers with a file name. Choosing "open without
  recovering" keeps the data until the buffer's first change replaces it.

## Development

Read [AGENTS.md](AGENTS.md) first: it describes the repository, the coding rules, and the
checks every change must pass. The design is in [designs/](designs/).

## License

GNU Affero General Public License v3.0; see [LICENSE](LICENSE).
