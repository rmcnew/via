# via: Initial Design

| | |
|---|---|
| **Status** | Draft for review |
| **Date** | 2026-12-13 |
| **Covers** | Version 1.0 of the `via` editor |
| **Related documents** | [AGENTS.md](../AGENTS.md), [rust-instructions.md](../rust-instructions.md) |

---

## Table of Contents

1. [Introduction](#1-introduction)
2. [Decision Summary](#2-decision-summary)
3. [Requirements](#3-requirements)
4. [Architecture](#4-architecture)
5. [Text Model](#5-text-model)
6. [Editing Engine](#6-editing-engine)
7. [Ex Commands, Search, and Substitute](#7-ex-commands-search-and-substitute)
8. [Windows, Tabs, and Rendering](#8-windows-tabs-and-rendering)
9. [Syntax Highlighting and Language Support](#9-syntax-highlighting-and-language-support)
10. [Environments: Local, SSH, and Devcontainers](#10-environments-local-ssh-and-devcontainers)
11. [Language Server Protocol Client](#11-language-server-protocol-client)
12. [Git Integration](#12-git-integration)
13. [Diff Mode](#13-diff-mode)
14. [File Browser and Fuzzy Finder](#14-file-browser-and-fuzzy-finder)
15. [Quickfix, :grep, and :make](#15-quickfix-grep-and-make)
16. [AI Agent Pane](#16-ai-agent-pane)
17. [Configuration](#17-configuration)
18. [Persistent State](#18-persistent-state)
19. [Logging and Diagnostics](#19-logging-and-diagnostics)
20. [Error Handling](#20-error-handling)
21. [Security Model](#21-security-model)
22. [Performance](#22-performance)
23. [Testing Strategy](#23-testing-strategy)
24. [Project Structure and Dependencies](#24-project-structure-and-dependencies)
25. [Roadmap](#25-roadmap)
26. [Risks](#26-risks)
27. [Open Questions](#27-open-questions)
28. [Appendix A: Default Key Bindings for via Features](#appendix-a-default-key-bindings-for-via-features)
29. [Appendix B: Example Configuration](#appendix-b-example-configuration)
30. [Appendix C: References](#appendix-c-references)

---

## 1. Introduction

### 1.1 Purpose of this document

This document turns the project overview in [AGENTS.md](../AGENTS.md) into a concrete design for
version 1.0 of `via`. It records the decisions made so far, defines the architecture,
subsystems, data models, and interfaces, and lays out a delivery plan.

It is the reference for implementation work. Where the implementation needs to diverge, update
this document or supersede it with a newer design document in `designs/`. The rules in
`AGENTS.md` and `rust-instructions.md` (zero warnings, no `unwrap`/`expect` in production code,
`thiserror` errors, Design by Contract, documentation requirements) apply to everything
described here; code sketches in this document are illustrative and follow those rules.

### 1.2 Product summary

`via` is a terminal text editor for Linux and macOS, written in async Rust. It offers a
Vim-compatible editing experience (modes, operator/motion grammar, registers, macros, ex
commands, windows and tab pages, diff mode) and builds in the tooling that Vim users usually
assemble from plugins:

- a file tree sidebar and a fuzzy finder;
- Git status, change signs, hunk navigation, and line blame;
- a Language Server Protocol (LSP) client;
- transparent editing on remote hosts over SSH and inside development containers;
- an AI agent pane that hosts agents such as Google Antigravity and Anthropic's Claude through
  the Agent Client Protocol (ACP).

`via` deliberately differs from Vim where Vim's design is a shortcoming: regular expressions
use Perl syntax, configuration is a TOML file rather than Vimscript, and safety features
(atomic saves, crash recovery, strict host-key checking, confirmation of agent actions) are on
by default.

### 1.3 Goals

| ID | Goal |
|----|------|
| G1 | **Vim fluency.** A Vim user is productive from the first minute; muscle memory for common editing works unchanged. |
| G2 | **Responsiveness.** Typing and rendering never wait on disk, network, language servers, Git, or agents. |
| G3 | **No data loss.** Saves are atomic; unsaved work survives crashes, disconnects, and terminal loss. |
| G4 | **Location transparency.** Local files, SSH hosts, and devcontainers support the same features. |
| G5 | **Batteries included.** LSP, Git, file browsing, fuzzy finding, and AI agents work out of the box, without a plugin ecosystem. |
| G6 | **Robustness.** A modular design with module boundaries guarded by contracts. |
| G7 | **Secure by default.** Untrusted content, remote hosts, external programs, and AI agents are treated as hostile. |

### 1.4 Scope of version 1.0

**In scope**

- Core Vim editing: Normal, Insert, Replace, Visual (character, line, block), and Command-line
  modes; counts, operators, motions, text objects; registers; dot repeat; macros; marks and
  jump lists; undo tree.
- Ex commands with ranges, including `:s`, `:g`, `:normal`, `:sort`, filters, and options.
- Windows, tab pages, buffers; Vimdiff mode.
- Syntax highlighting with tree-sitter; themes.
- File tree sidebar and fuzzy finder.
- Quickfix and location lists, `:grep`, `:make`.
- Persistent state: persistent undo, registers, marks, and history across sessions.
- LSP client: diagnostics, completion, hover, navigation, rename, code actions, formatting.
- Git: status, change signs, hunk preview/navigation/reset, current-line blame.
- Remote editing over SSH; devcontainer attach and start.
- AI agent pane as an ACP client.
- Crash recovery, atomic saves, external-change detection.

**Deferred beyond 1.0**

| Feature | Notes |
|---------|-------|
| Folding | Diff mode collapses unchanged regions without general folding (see [§13](#13-diff-mode)). |
| Embedded terminal (`:terminal`) | Requires a terminal-emulator component. |
| Plugin or scripting system | Internal command, event, and service APIs are kept clean so one can be added later. |
| Git staging and committing | 1.0 shows status and hunks; commits are made from a shell. |
| Spell checking, abbreviations, digraphs | Candidates for 1.x. |
| LSP semantic tokens, inlay hints, code lens, call hierarchy | Candidates for 1.x. |
| tree-sitter text objects and indentation queries | Candidates for 1.x. |
| EditorConfig support | Candidate for 1.x. |
| Windows as a host platform; non-POSIX remote hosts | Not planned for 1.x. |

**Permanently out of scope**

- Vimscript, Vim's regular expression dialect, and Vim plugin compatibility.

### 1.5 Terminology

| Term | Meaning |
|------|---------|
| Buffer | In-memory text, usually backed by a file. |
| Window | A view onto a buffer, with its own cursor and scroll position. |
| Tab page | A collection of windows arranged in a split layout. |
| Panel | A sidebar region (file tree, agent pane) shown alongside the tab page's windows. |
| Environment | Where files live and processes run: the local machine, an SSH host, or a container. |
| Location | A pair of an environment and an absolute path within it. |
| Revision | A per-buffer counter that increases with every change to the buffer's text. |
| Snapshot | An immutable, cheaply cloned copy of a buffer's text at a revision. |
| Transaction | A set of edits applied atomically to a buffer; the unit of change tracking. |
| Effect | A request from the editor core for the outside world to do something (read a file, notify a language server). |
| Service | A long-running async task that performs effects and reports results (LSP, Git, ACP, environments). |
| Core | The pure, synchronous part of the editor: text, editing engine, ex commands, layout model. |
| ACP | Agent Client Protocol: JSON-RPC over stdio between an editor (client) and an AI agent. |

---

## 2. Decision Summary

**Decided** items were confirmed by the maintainer (in `AGENTS.md` or during design review on
2026-12-13). **Proposed** items are recommendations made by this document; they stand unless
changed during review. Items still needing a decision are listed in
[§27](#27-open-questions).

| # | Area | Decision | Status |
|---|------|----------|--------|
| D1 | Async runtime | `tokio` | Decided |
| D2 | Terminal UI | `ratatui` with the crossterm backend | Decided |
| D3 | Regular expressions | `fancy-regex`, Perl-compatible subset only; `^`/`$` match at every line; fancy-regex replacement syntax | Decided |
| D4 | Error types | `thiserror` | Decided |
| D5 | Module contracts | `contracts` crate (Design by Contract) | Decided |
| D6 | Platforms | Linux and macOS | Decided |
| D7 | Text buffer | `ropey` 1.6 rope | Decided |
| D8 | Syntax highlighting | tree-sitter | Decided |
| D9 | Process model | Single process; the core stays UI-independent | Decided |
| D10 | Configuration | TOML file | Decided |
| D11 | Plugins | None in 1.0; internal seams kept | Decided |
| D12 | SSH transport | System OpenSSH through the `openssh` crate, file I/O over SFTP | Decided |
| D13 | Devcontainers | Attach to running containers; start them with the `devcontainer` CLI | Decided |
| D14 | AI agents | ACP client only; agents supply models, auth, and tools | Decided |
| D15 | Git scope | Status, change signs, hunks, current-line blame | Decided |
| D16 | File browser | Tree sidebar plus fuzzy finder | Decided |
| D17 | Extra Vim features in 1.0 | Quickfix/`:grep`/`:make`; persistent state | Decided |
| D18 | Git access | Run the `git` CLI inside the buffer's environment | Proposed |
| D19 | LSP transport | `async-lsp` with `lsp-types`; UTF-8 position encoding preferred | Proposed |
| D20 | Grammars | Compiled into the binary, selected by Cargo features | Proposed |
| D21 | Fuzzy matching | `nucleo` | Proposed |
| D22 | Diff algorithm | `imara-diff` (histogram) | Proposed |
| D23 | Clipboard | `arboard`, with OSC 52 for remote terminal sessions | Proposed |
| D24 | Where agents run | In the same environment as the project | Proposed |
| D25 | Agent edits | Applied to buffers (not disk) and reviewed in diff mode | Proposed |
| D26 | Crash recovery | Recovery files in the state directory, not swap files beside the file | Proposed |
| D27 | Option defaults | Vim semantics with modernized defaults (as Neovim chose) | Proposed |
| D28 | via-specific commands | Capitalized ex commands with subcommands (`:Lsp restart`, `:Git blame`) | Proposed |
| D29 | Project-local config | Supported, ignored until the user trusts the project | Proposed |
| D30 | `:make` error formats | Regex patterns with named groups instead of Vim's `errorformat` | Proposed |
| D31 | Crate layout | One library crate plus a thin binary, per `AGENTS.md` §3 | Proposed |

---

## 3. Requirements

### 3.1 Functional requirements

| ID | Requirement |
|----|-------------|
| **Editing** | |
| FR-ED-1 | Normal, Insert, Replace, Visual (char/line/block), Operator-pending, and Command-line modes with Vim semantics. |
| FR-ED-2 | Operator/motion/text-object grammar with counts and registers, including Vim's motion-type rules (exclusive, inclusive, linewise, blockwise, and forced types). |
| FR-ED-3 | Registers: unnamed, numbered, named (with append), small delete, read-only, last search, black hole, and clipboard registers. |
| FR-ED-4 | Dot repeat; macro recording and playback; `:normal`. |
| FR-ED-5 | Undo tree with `u`, `<C-r>`, `U`, `g-`, `g+`, `:undolist`, `:earlier`, `:later`, and persistence across sessions. |
| FR-ED-6 | Marks (local, global, special), jump list, change list. |
| FR-ED-7 | Key mappings per mode, recursive and non-recursive, with timeouts. |
| **Ex commands** | |
| FR-EX-1 | Ex command line with ranges, `!` variants, `\|` chaining, history, and completion. |
| FR-EX-2 | Search (`/`, `?`, `n`, `N`, `*`, `#`) with incremental search and match highlighting. |
| FR-EX-3 | `:s`, `:g`, `:v`, `:sort`, `:normal`, filters (`:{range}!`), `:r !`, `:w !`. |
| FR-EX-4 | Options with `:set`, `:setlocal`, `:setglobal` and Vim value syntax. |
| **Files** | |
| FR-FI-1 | Open, edit, and save UTF-8 and other encodings; preserve line endings, BOM, and final newline. |
| FR-FI-2 | Atomic saves that preserve permissions; detect external changes and write conflicts. |
| FR-FI-3 | Crash recovery for every modified buffer. |
| **Layout** | |
| FR-LA-1 | Horizontal and vertical splits, tab pages, buffer list, alternate file. |
| FR-LA-2 | Status line, tab line, command line, message history. |
| FR-LA-3 | Diff mode for 2 to 4 buffers with diff navigation and `:diffget`/`:diffput`. |
| **Navigation** | |
| FR-NV-1 | File tree sidebar with Git status and file operations. |
| FR-NV-2 | Fuzzy finder for files, buffers, recent files, live grep, symbols, and commands. |
| FR-NV-3 | Quickfix and location lists; `:grep`, `:make`, LSP results feed them. |
| **Languages** | |
| FR-LG-1 | Language detection and tree-sitter highlighting with injections. |
| FR-LG-2 | LSP: diagnostics, completion, hover, signature help, go-to (definition, declaration, type, implementation), references, rename, code actions, formatting, document and workspace symbols. |
| **Git** | |
| FR-GT-1 | File status in the tree and status line; branch with ahead/behind counts. |
| FR-GT-2 | Change signs; hunk navigation, preview, and reset; current-line blame; diff against the index. |
| **Environments** | |
| FR-EN-1 | Open files on SSH hosts with full feature support (LSP, Git, grep, agents run remotely). |
| FR-EN-2 | Attach to running devcontainers; start devcontainers via the `devcontainer` CLI. |
| **AI agents** | |
| FR-AI-1 | Chat with ACP agents in a side pane; preset configurations for Google Antigravity and Claude. |
| FR-AI-2 | Agents read buffers (including unsaved changes), propose edits reviewed in diff mode, and run commands only with permission. |
| **Persistence** | |
| FR-PS-1 | Persist undo history, registers, marks, last cursor positions, command and search history, and recent files. |

### 3.2 Non-functional requirements

| ID | Category | Requirement |
|----|----------|-------------|
| NFR-1 | Latency | Keystroke-to-frame time under 16 ms at the 99th percentile for files up to 1 million lines, excluding background work. |
| NFR-2 | Startup | First frame within 100 ms when opening a local file of 10,000 lines (no LSP wait). |
| NFR-3 | Large files | Open a 100 MiB local file within 2 seconds and remain editable; highlighting degrades gracefully. |
| NFR-4 | Memory | Base memory under 50 MiB; per-buffer overhead roughly proportional to text size (rope plus undo). |
| NFR-5 | Reliability | No user data loss on crash, kill, terminal loss (SIGHUP), or network loss. |
| NFR-6 | Round trip | Opening and saving an unmodified file produces byte-identical output (subject to `fixendofline`, see [§5.6](#56-loading-and-saving-files)). |
| NFR-7 | Security | See [§21](#21-security-model). |
| NFR-8 | Portability | Linux (x86-64, aarch64) and macOS (aarch64, x86-64) hosts; POSIX remote hosts. |
| NFR-9 | Terminals | Works in any terminal with 16 colors; uses true color, Kitty keyboard protocol, and focus events when available. |
| NFR-10 | Privacy | No telemetry. Network access only to hosts the user opens and services the user configures (agents, language servers). |
| NFR-11 | Maintainability | All checks in `AGENTS.md` §15 pass; modules are independently testable. |

The latency, startup, and memory numbers are proposed targets, to be validated with benchmarks
during M1 to M3 ([§25](#25-roadmap)).

---

## 4. Architecture

### 4.1 System context

```mermaid
flowchart LR
    user([User]) <--> term[Terminal emulator]
    term <--> via[via process]
    via <--> lfs[(Local file system)]
    via <-->|ssh mux + SFTP| ssh[SSH hosts]
    via <-->|docker or podman exec| ctr[Containers]
    via <-->|devcontainer CLI| dcli[devcontainer up]
    via <-->|JSON-RPC over stdio| lsp[Language servers]
    via <-->|CLI| git[git]
    via <-->|ACP over stdio| agents["ACP agents (agy acp, claude-agent-acp)"]
    agents <--> providers[(Model providers)]
```

Language servers, `git`, grep/make jobs, and ACP agents are child processes. Each runs in the
environment of the project it serves: locally, on the SSH host (through the multiplexed SSH
connection), or inside the container (through `docker exec`/`podman exec`).

### 4.2 Layers

```mermaid
flowchart TB
    subgraph app_layer ["app: wiring and event loop"]
      evloop[Event loop]
    end
    subgraph ui_layer ["ui: ratatui"]
      render[Rendering]
      decode[Input decoding]
    end
    subgraph core_layer ["core: pure, synchronous editor logic"]
      text[Text and undo] --- edit[Editing engine]
      edit --- ex[Ex commands]
      ex --- layout[Layout model]
    end
    subgraph services_layer ["services: async tasks that own I/O"]
      env[Environments] --- lspS[LSP]
      lspS --- gitS[Git]
      gitS --- acpS[ACP]
      acpS --- jobs[Jobs]
      jobs --- workers[Syntax, search, diff, and picker workers]
    end
    evloop --> core_layer
    evloop --> ui_layer
    evloop --> services_layer
    ui_layer --> core_layer
```

| Layer | Contents | May depend on | Must not depend on |
|-------|----------|---------------|--------------------|
| `core` | Text model, undo, marks, registers, editing engine, keymaps, ex commands, search logic, layout model, options, quickfix model, diff model | Pure crates (`ropey`, `fancy-regex`, `unicode-*`, `imara-diff`) | `tokio`, `ratatui`, any I/O |
| `ui` | Terminal setup/teardown, input decoding, widgets, rendering | `core`, `ratatui` | `services` |
| `services` | Environments, file loading/saving, LSP, Git, ACP, jobs, background workers, persistence | `core` types, `tokio`, protocol crates | `ui` |
| `app` | Event loop, effect dispatch, startup and shutdown | Everything | |

This follows `AGENTS.md` §8.2: the core is pure and testable without a terminal; side effects
sit behind traits; services communicate with typed messages; input decoding is separate from
command execution. Keeping the core free of terminal types also keeps a future client/server
split possible (D9).

### 4.3 Event loop and state ownership

A single `Editor` value owns all editor state and lives on the main task. Nothing else mutates
it. Services and workers own their own state and talk to the editor only through messages.

```rust
/// Everything that can wake the main loop.
#[derive(Debug)]
pub enum Event {
    /// Keys, paste, resize, focus, and mouse events from the terminal.
    Terminal(TerminalEvent),
    /// Replies and notifications from services and workers.
    Service(ServiceMessage),
    /// A timer fired: key-mapping timeout, idle timer, or a debounce.
    Timer(TimerId),
    /// A termination signal was received.
    Shutdown(ShutdownReason),
}

/// A request from the core for the outside world to act.
#[derive(Debug)]
pub enum Effect {
    LoadFile { buffer: BufferId, location: Location },
    SaveFile { buffer: BufferId, snapshot: Snapshot, options: SaveOptions },
    Lsp(LspRequest),
    Git(GitRequest),
    Agent(AgentRequest),
    RunJob(JobSpec),
    Syntax(SyntaxRequest),
    Search(SearchRequest),
    SetTimer { id: TimerId, after: std::time::Duration },
    // ...
}
```

The loop:

1. Waits with `tokio::select!` on terminal input (crossterm `EventStream`), the service
   message channel, timers, and signals.
2. Drains every event that is already available (so a burst of keys or messages is handled as
   one batch).
3. Feeds each event to the core, which mutates `Editor` and returns a list of `Effect`s.
4. Dispatches effects to services over bounded channels.
5. Renders one frame if anything visible changed.

```mermaid
sequenceDiagram
    participant T as Terminal
    participant L as Event loop
    participant C as Core (Editor)
    participant S as Services
    participant U as UI
    T->>L: Key event "x"
    L->>C: handle(Event::Terminal)
    C->>C: decode keys, run command, apply transaction
    C-->>L: effects [Lsp didChange, Syntax reparse, Git hunks]
    L->>S: dispatch effects
    L->>U: render(&Editor)
    U->>T: draw frame
    S-->>L: ServiceMessage (new syntax tree, rev 42)
    L->>C: handle(Event::Service)
    L->>U: render(&Editor)
```

### 4.4 Snapshots and revisions

- Every buffer has a `Revision` that increases with each applied transaction.
- `ropey::Rope` clones in O(1) and shares structure, so background work receives a
  `Snapshot { buffer, revision, text: Rope }` rather than a lock.
- Every background result carries the revision it was computed for. When it arrives, the core
  applies it only if it is still meaningful for the current revision (for example, a syntax
  tree can be edited forward; a stale completion list is dropped).
- Long-running work (search, parsing, diffing, fuzzy matching) is cancellable; a newer request
  of the same kind cancels the older one ("latest wins").

### 4.5 Module map

| Module | Layer | Responsibility |
|--------|-------|----------------|
| `app` | app | Event loop, effect dispatch, startup, shutdown, signal handling |
| `core::text` | core | Rope wrapper, coordinate newtypes, edits, transactions, change sets |
| `core::undo` | core | Undo tree and its serialization model |
| `core::marks` | core | Marks, jump list, change list, position mapping through edits |
| `core::registers` | core | Register store and register semantics |
| `core::edit` | core | Modes, command grammar, motions, text objects, operators, insert mode, dot repeat, macros |
| `core::keymap` | core | Key notation, mapping tries, timeout handling |
| `core::ex` | core | Ex parser, ranges, command registry, command implementations |
| `core::search` | core | Pattern validation (Perl subset), compilation, substitution logic |
| `core::options` | core | Option registry, scopes, `:set` parsing |
| `core::layout` | core | Tab pages, split trees, windows, panels |
| `core::quickfix` | core | Quickfix and location list models |
| `core::diff` | core | Diff model and diff-mode navigation |
| `env` | services | `Environment` trait; local, SSH, and container implementations; paths and locations |
| `files` | services | Loading, decoding, encoding, saving, external change detection, recovery files |
| `syntax` | services | Language registry, tree-sitter worker, highlight queries |
| `lsp` | services | Language server lifecycle, document sync, requests |
| `git` | services | Repository detection, status, hunks, blame |
| `acp` | services | ACP client, agent processes, session handling |
| `jobs` | services | External commands: `:grep`, `:make`, filters, `:!` |
| `picker` | services | Fuzzy finder sources and the matcher worker |
| `tree` | services | File tree loading and file operations |
| `persist` | services | Persistent state and undo files |
| `config` | services | Configuration loading, validation, project trust |
| `ui` | ui | Terminal lifecycle, input decoding, rendering, widgets, themes |

### 4.6 Startup and shutdown

**Startup**

1. Parse command-line arguments with `clap` (`via [options] [files...]`, `-d` diff mode,
   `-R` read-only, `-o`/`-O`/`-p` splits/tabs, `+{N}` and `+/{pattern}`, `-r` recovery list,
   `--clean` to skip configuration).
2. Initialize logging ([§19](#19-logging-and-diagnostics)).
3. Load configuration. Errors do not abort startup: via starts with defaults for the invalid
   parts and shows the errors after the first frame.
4. Install via's panic hook (writes recovery files and a crash log), then call
   `ratatui::try_init()`, which adds its own hook that restores the terminal
   (`AGENTS.md` §8.4).
5. Start services lazily: open the requested files, draw the first frame, then start Git
   status, language servers, and other services in the background.

**Shutdown**

- `:q` refuses to quit with unsaved changes (Vim's E37/E162); `:q!` and `:qa!` discard them.
- On exit, via sends LSP `shutdown`/`exit` (bounded wait), stops agent processes, flushes
  persistent state, removes recovery files of saved buffers, and restores the terminal.
- On SIGTERM or SIGHUP, via writes recovery files for all modified buffers before exiting
  (Vim preserves swap files on SIGHUP).
- `<C-z>` suspends: restore the terminal, stop the process with SIGTSTP (via the `nix` crate's
  safe `raise`), and re-initialize the terminal on SIGCONT.

---

## 5. Text Model

### 5.1 Buffers

```rust
/// In-memory text with its file metadata and editing history.
#[derive(Debug)]
pub struct Buffer {
    id: BufferId,
    text: ropey::Rope,
    revision: Revision,
    /// `None` for scratch buffers.
    location: Option<Location>,
    kind: BufferKind,
    file: FileMetadata,
    options: BufferOptions,
    undo: UndoTree,
    marks: BufferMarks,
    language: Option<LanguageId>,
}

/// What a buffer is used for; controls which commands apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    File,
    Scratch,
    Help,
    Quickfix,
    AgentTranscript,
    AgentPrompt,
    DiffBase,
}

/// What was learned about the file when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMetadata {
    encoding: Encoding,
    bom: bool,
    line_ending: LineEnding,
    end_of_line: bool,
    /// Size, modification time, and content hash at the last read or write.
    fingerprint: Option<Fingerprint>,
    read_only: bool,
}
```

Buffers live in a slot map keyed by `BufferId` (generational IDs, so stale IDs are detected).
The buffer's "modified" state is derived from the undo tree: it is modified when the current
undo state differs from the state that was last written.

### 5.2 Coordinates

Mixing coordinate systems is a classic source of editor bugs, so each has its own newtype
(`AGENTS.md` §6.4):

| Type | Meaning | Used by |
|------|---------|---------|
| `ByteIdx` | Byte offset into the buffer | Canonical storage for ranges, marks, cursors; tree-sitter; fancy-regex; LSP UTF-8 |
| `CharIdx` | Unicode scalar index | Boundary with `ropey`'s char-based API only |
| `LineIdx` | Zero-based line index | Internal; ex commands and the UI show one-based numbers |
| `ByteCol` | Byte offset within a line | Positions (`line`, `byte_col`) |
| `DisplayCol` | Screen column after tab expansion and character widths | Rendering, `curswant`, the `\|` motion, block selections |
| `Utf16Col` | UTF-16 code unit offset within a line | LSP servers that do not support UTF-8 positions |

Rules:

- Cursors and marks always sit on grapheme-cluster boundaries (`unicode-segmentation`).
  Motions move by grapheme cluster where Vim moves by character.
- Display widths come from `unicode-width`; tabs expand to `tabstop`; control characters
  display as `^X` (two columns) and other non-printable characters as `<xx>` hex, so they are
  never sent raw to the terminal (`AGENTS.md` §11).
- Each window keeps `curswant` (the desired display column) for vertical motions, as Vim does.
- In Normal mode the cursor rests on a character (never past the end of a non-empty line); in
  Insert mode it may sit after the last character.

### 5.3 Edits, transactions, and change sets

```rust
/// One replacement of a byte range with new text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    range: std::ops::Range<ByteIdx>,
    replacement: String,
}

/// Edits applied together as one change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Transaction {
    /// Sorted, non-overlapping, relative to the text before the transaction.
    edits: Vec<Edit>,
    cursor_before: Option<Position>,
    cursor_after: Option<Position>,
}
```

Applying a transaction produces a `ChangeSet` containing:

- the inverse transaction (for undo);
- per-edit change records with start, old end, and new end as both byte offsets and
  (row, byte column) points, which is exactly the shape that tree-sitter's `InputEdit` and LSP
  incremental synchronization need;
- a position-mapping function used to move marks, other windows' cursors, diagnostics, and
  highlights through the edit (with left/right bias).

Contracts guard the boundary:

```rust
use contracts::*;

impl Buffer {
    /// Applies `transaction` and returns the resulting change set.
    ///
    /// # Panics
    ///
    /// Panics if the edits are unsorted, overlap, or fall outside the buffer
    /// (contract violation).
    #[requires(
        transaction.is_well_formed(self.len_bytes()),
        "edits are sorted, disjoint, and in bounds"
    )]
    #[ensures(
        self.revision > old(self.revision),
        "every applied transaction advances the revision"
    )]
    pub fn apply(&mut self, transaction: Transaction) -> ChangeSet {
        // ...
    }
}
```

A transaction that comes from outside the core (an LSP workspace edit, an agent write) is
validated and converted to a `Transaction` first; invalid input becomes an error, never a
contract violation (`AGENTS.md` §7.1).

### 5.4 Undo tree

`via` implements Vim's undo tree:

- Nodes hold a transaction, its inverse, cursor positions, a sequence number, and a timestamp.
- `u` and `<C-r>` move along the current branch; `g-` and `g+` move chronologically across
  branches; `:undo {N}`, `:undolist`, `:earlier`, and `:later` (with counts, `s`/`m`/`h`/`d`/`f`
  units) are supported.
- `U` (undo all changes on the last changed line) is supported as in Vim.
- **Grouping:** one Normal-mode command is one undo step; an Insert-mode session (from entering
  Insert mode to leaving it) is one step, split by `<C-g>u`; a `:s` or `:g` command is one step;
  an applied agent change set is one step.
- `undolevels` (default 1000) limits history size.

**Persistent undo** (D17): when a file is written, its undo tree is saved to the state
directory ([§18](#18-persistent-state)) together with a hash of the written content. When the
file is read and the hash matches, the tree is restored; otherwise it is discarded with a
message, as Vim does. `undofile` defaults to on (a deliberate change from Vim's default).

### 5.5 Marks, jump list, change list

| Kind | Scope | Persisted |
|------|-------|-----------|
| `a`-`z` | Buffer | Yes, per file |
| `A`-`Z` | Global (location and position) | Yes |
| `0`-`9` | Last positions on exit | Yes |
| `` ` `` `'` `"` `[` `]` `<` `>` `^` `.` | Special, as in Vim | `"` (last position) per file |
| Jump list | Window (100 entries) | Yes |
| Change list | Buffer | Yes |

Marks move with edits through the change set's position mapping. A lowercase mark on a deleted
line is removed, as in Vim.

### 5.6 Loading and saving files

File I/O runs in the `files` service through the buffer's environment
([§10](#10-environments-local-ssh-and-devcontainers)); the core only sees results.

**Decoding**

1. A byte-order mark selects UTF-8, UTF-16LE, or UTF-16BE.
2. Otherwise, valid UTF-8 is read as UTF-8.
3. Otherwise, the file is read as ISO-8859-1 (Latin-1), which maps each byte to one character
   and therefore round-trips any byte sequence exactly (Vim's `fileencodings` fallback). Note:
   `encoding_rs` follows the WHATWG standard, in which the `latin1` label means
   windows-1252, which does not round-trip bytes 0x80-0x9F; the fallback therefore uses a
   direct byte-to-character conversion.
4. `:e ++enc={name}` reads with any encoding supported by `encoding_rs`.

**Line endings** follow Vim's `fileformats=unix,dos`: if every line ends with CRLF the buffer
uses `fileformat=dos` and stores LF only; otherwise it uses `unix` and any CR characters stay in
the text (shown as `^M`). `endofline` records whether the file ended with a newline;
`fixendofline` (default on, as in Vim) adds one on write.

**Large files** are read in the background in chunks into a `RopeBuilder`; the window shows a
progress indicator meanwhile.

**Saving** (`AGENTS.md` §11, "Write files safely"):

1. Encode the snapshot with the buffer's encoding, BOM, and line endings.
2. Write to a temporary file in the same directory, `fsync` it, apply the original file's
   permissions (and owner where permitted), and rename it over the original.
3. If the file has multiple hard links, or the directory is not writable, write in place
   instead, keeping a copy of the original in the state directory until the write succeeds
   (Vim's `backupcopy=auto` behavior).
4. Symbolic links are preserved: the link target is written.
5. Over SFTP, the rename uses OpenSSH's POSIX rename extension so it replaces the target
   atomically.

**External changes** are detected by comparing the stored fingerprint (size, modification time,
and a content hash for files under a size limit) with the file on disk:

- before every write: if the file changed since it was read, the write fails with Vim's
  warning, and `:w!` overrides it;
- when the terminal regains focus, when entering a buffer, after shell commands, and through
  local file watching (`notify`) for open files;
- with `autoread` (default on), unmodified buffers reload silently; modified buffers prompt.

### 5.7 Crash recovery

`via` writes a recovery file for each modified buffer (D26):

- **Where:** `$XDG_STATE_HOME/via/recovery/` (also for remote buffers, which are recovered
  locally), with file mode 0600. Vim puts swap files next to the edited file; via keeps
  repositories and remote hosts clean instead.
- **What:** the buffer's location, the fingerprint of the file as read, the text snapshot, and
  the owning process ID and host name.
- **When:** after `updatetime` milliseconds of idle time (default 4000) or every `updatecount`
  changes (default 200), as in Vim. Writing happens in the background from a snapshot.
- **Removal:** on save, on discarding changes, and on clean exit.
- **On open:** if a recovery file exists for the location:
  - and its owner process is alive, via reports that the file is being edited by another `via`
    instance and offers: open read-only, edit anyway, or quit;
  - otherwise via offers: recover, show the differences in diff mode, delete the recovery file,
    or open the file without recovering.
- `:recover` and `via -r` list and restore recovery files.

---

## 6. Editing Engine

### 6.1 Modes

```mermaid
stateDiagram-v2
    [*] --> Normal
    Normal --> Insert: i a o I A O c s S C
    Normal --> Replace: R
    Normal --> Visual: v V Ctrl-V
    Normal --> OperatorPending: d c y > < = g~ gu gU gq !
    Normal --> CommandLine: colon slash question-mark
    OperatorPending --> Normal: motion / text object / Esc
    OperatorPending --> Insert: c + motion
    Visual --> Normal: Esc / operator
    Visual --> Insert: c s I A (block)
    Visual --> CommandLine: colon
    Insert --> Normal: Esc / Ctrl-C
    Insert --> InsertNormal: Ctrl-O
    InsertNormal --> Insert: after one command
    Replace --> Normal: Esc
    CommandLine --> Normal: Enter / Esc
```

```rust
/// The editor's current mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Replace,
    Visual(VisualKind),
    CommandLine(CommandLineKind),
    /// Insert mode suspended for one Normal-mode command (`<C-o>`).
    InsertNormal,
}
```

Operator-pending is a state of the command parser rather than a separate mode value.

### 6.2 Input pipeline

```mermaid
flowchart LR
    ct[crossterm Event] --> dec["ui: decode to KeyInput"]
    dec --> map["core::keymap: mapping trie"]
    map -- "complete mapping or no match" --> keys[resolved keys]
    map -- "ambiguous prefix" --> timer[wait timeoutlen]
    timer --> keys
    keys --> parser[command parser for current mode]
    parser --> cmd[Command value]
    cmd --> exec["execute: transactions, cursor moves, effects"]
```

- **Decoding.** crossterm key events become `KeyInput` values in Vim key notation
  (`<C-w>`, `<S-Tab>`, `<M-x>`, `<F5>`). When the terminal supports it, via enables the Kitty
  keyboard enhancement flags so that keys such as `<C-i>` and `<Tab>`, or `<C-m>` and
  `<CR>`, can be told apart.
- **Paste.** Bracketed paste arrives as one event and is inserted as a single undo step without
  triggering mappings or auto-indent.
- **Mappings.** Each mode has a trie of mappings (built-in defaults plus configuration). An
  ambiguous prefix waits `timeoutlen` (default 1000 ms). Mappings are non-recursive unless
  marked recursive; recursion stops at `maxmapdepth` (1000). A mapping's right-hand side is
  either a key sequence or a named action (for via features, such as `picker.files`).
- **Recording.** Macro recording captures keys as typed (before mappings), as Vim does.

### 6.3 Command grammar

The Normal-mode parser is an explicit state machine that accumulates
`["x][count]operator[count](motion | text-object)` and produces a typed command:

```rust
/// A fully parsed Normal-mode command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalCommand {
    /// Move the cursor.
    Motion { motion: Motion, count: Count },
    /// Apply an operator to a motion, a text object, or whole lines (`dd`, `cc`).
    Operator {
        operator: Operator,
        register: Option<RegisterName>,
        target: Target,
        forced: Option<MotionKind>,
    },
    /// Commands that act directly (`x`, `p`, `J`, `r{char}`, `~`, `.`, `u`, ...).
    Action { action: Action, count: Count, register: Option<RegisterName> },
    /// Enter Insert, Replace, Visual, or Command-line mode.
    EnterMode { mode: Mode, count: Count },
}
```

Rules that must match Vim exactly, each with dedicated tests:

- counts multiply (`2d3w` deletes six words);
- motion types: exclusive, inclusive, linewise, blockwise, and the forced types `v`, `V`, and
  `<C-v>` after an operator;
- the special cases in `:help exclusive-linewise`, `cw` acting like `ce` on a non-blank, and
  `dw` on the last word of a line;
- operators on failed motions do nothing and abort a running macro.

### 6.4 Command catalog

**Motions**

| Group | Commands |
|-------|----------|
| Left/right | `h` `l` `0` `^` `$` `g_` `\|` `f` `F` `t` `T` `;` `,` `<BS>` `<Space>` |
| Up/down | `j` `k` `gj` `gk` `+` `-` `_` `G` `gg` `{count}%` `<CR>` |
| Words | `w` `b` `e` `ge` `W` `B` `E` `gE` |
| Text structure | `(` `)` `{` `}` `[[` `]]` `[]` `][` |
| Search | `/` `?` `n` `N` `*` `#` `g*` `g#` `gd` `gD` |
| Marks and jumps | `` ` `` (backtick) `'` ``` `` ``` (double backtick) `''` `<C-o>` `<C-i>` `g;` `g,` |
| Screen | `H` `M` `L` |
| Matching | `%`, `[(` `[{` `])` `]}` |

**Scrolling:** `<C-e>` `<C-y>` `<C-d>` `<C-u>` `<C-f>` `<C-b>` `zt` `zz` `zb` `z<CR>` `z.`
`z-` `zh` `zl` `zs` `ze`.

**Text objects:** `iw` `aw` `iW` `aW` `is` `as` `ip` `ap`, the bracket objects `i(` `a(`
`ib` `ab` `i[` `a[` `i{` `a{` `iB` `aB` `i<` `a<`, tags `it` `at`, and quotes `i"` `a"`
`i'` `a'` `` i` `` `` a` ``.

**Operators:** `d` `c` `y` `<` `>` `=` `g~` `gu` `gU` `g?` `gq` `gw` `!`. The `=` operator
uses LSP range formatting when available, else `equalprg`, else auto-indent. `gq` uses
`formatprg` when set, else `textwidth`-based formatting.

**Other Normal-mode commands:** `x` `X` `s` `S` `r` `R` `J` `gJ` `p` `P` `gp` `gP` `]p` `[p`
`~` `.` `u` `<C-r>` `U` `<C-a>` `<C-x>` (with `nrformats`), `q` `@` `@@` `&` `g&` `gi` `gv`
`ga` `g8` `<C-g>` `<C-^>` `ZZ` `ZQ` `K`.

**Insert mode:** `<C-r>{register}` (and `<C-r><C-r>`, `<C-r><C-o>`), `<C-w>` `<C-u>` `<C-h>`
`<C-t>` `<C-d>` `<C-o>` `<C-v>` `<C-a>` `<C-@>` `<C-e>` `<C-y>` `<C-n>` `<C-p>` (keyword
completion), `<C-x><C-o>` (LSP completion), `<C-x><C-f>` (file names), `<C-g>u`, `<Insert>`.

**Visual mode:** `o` `O` `gv` `I` `A` (block), `c` `s` `r` `J` `u` `U` `~` `>` `<` `p`, `$`
in block mode, and `:` (inserts `'<,'>`).

### 6.5 Registers and clipboard

| Register | Meaning |
|----------|---------|
| `"` | Unnamed: last delete or yank |
| `0` | Last yank |
| `1`-`9` | Delete history (linewise and multi-line deletes) |
| `a`-`z`, `A`-`Z` | Named; uppercase appends |
| `-` | Small (within-line) delete |
| `.` `:` `%` `#` `/` | Last inserted text, last command line, current file, alternate file, last search (read-only) |
| `_` | Black hole |
| `+`, `*` | System clipboard and primary selection |

Each register stores text plus a type (characterwise, linewise, blockwise with width).

**Clipboard** (D23): `+` and `*` use `arboard` (X11, Wayland, macOS). When via runs inside an
SSH session (detected through `SSH_TTY`) or no clipboard is reachable, writes to `+`/`*` use
the OSC 52 terminal escape sequence, so the text lands on the user's local clipboard; reads fall
back to the last text written. The `clipboard` option (`unnamed`, `unnamedplus`) works as in
Vim. The `=` expression register is not available, because via has no expression language.

### 6.6 Repeat and macros

- **Dot repeat** stores the last change as the post-mapping key sequence that produced it,
  including inserted text, and replays it with mappings disabled, as Vim's redo buffer does.
  A count given to `.` replaces the original count.
- **Macros:** `q{register}` records typed keys into a register as text; `@{register}` feeds the
  register's contents as typed input (mappings apply); `@@` repeats; `:{range}normal` runs
  Normal-mode keys per line. Recursion depth is bounded, and any failing command aborts the
  macro, as in Vim.

### 6.7 Options

Options are typed (boolean, number, string, string list, flag list), validated, and scoped
(global, window-local, buffer-local) as in Vim. `:set` supports `opt`, `noopt`, `opt!`,
`opt?`, `opt=val`, `+=`, `-=`, `^=`, `opt&`, and `:setlocal`/`:setglobal`.

Defaults follow Vim semantics with modernized values where Vim's defaults exist only for vi
compatibility (D27):

| Option | Default | Notes |
|--------|---------|-------|
| `autoindent` | on | |
| `autoread` | on | |
| `backspace` | `indent,eol,start` | |
| `clipboard` | empty | |
| `cursorline` | off | |
| `diffopt` | `internal,filler,closeoff,algorithm:histogram` | |
| `expandtab`, `tabstop`, `shiftwidth`, `softtabstop` | off, 8, 8, 0 | Overridden per language |
| `fileformats` | `unix,dos` | |
| `fixendofline` | on | |
| `hlsearch`, `incsearch` | on, on | |
| `ignorecase`, `smartcase` | off, off | |
| `laststatus` | 2 | |
| `list`, `listchars` | off, `tab:> ,trail:-,nbsp:+` | |
| `modeline` | off | Security ([§21](#21-security-model)) |
| `mouse` | `nvi` | See [§27](#27-open-questions) |
| `number`, `relativenumber` | off, off | |
| `scrolloff`, `sidescrolloff` | 5, 0 | |
| `shiftround` | off | |
| `showcmd`, `showmode` | on, on | |
| `signcolumn` | `auto` | |
| `splitbelow`, `splitright` | off, off | |
| `textwidth` | 0 | |
| `timeoutlen`, `ttimeoutlen` | 1000, 50 | |
| `undofile`, `undolevels` | on, 1000 | |
| `updatetime`, `updatecount` | 4000, 200 | |
| `wildmenu` | on | |
| `wrap`, `wrapscan` | on, on | |

### 6.8 Documented deviations from Vim

| Area | Vim | via |
|------|-----|-----|
| Regular expressions | Vim dialect | Perl-compatible subset of fancy-regex (`AGENTS.md` §10.1) |
| `^` and `$` | Match at line boundaries | Same, implemented as multi-line mode; `(?-m)` for whole-text anchors |
| `:s` replacement strings | `\1`, `&`, `~`, `\n` | fancy-regex `Expander` syntax (`$1`, `${name}`, `$0`, `$$`); validated before use |
| Configuration | vimrc / Vimscript | TOML ([§17](#17-configuration)) |
| Expressions | Vimscript (`:let`, `<C-r>=`, `=` register) | Not available |
| Swap files | Next to the edited file | Recovery files in the state directory |
| `undofile` | Off by default | On by default |
| Modelines | On (restricted) | Off by default |
| `K` and `gd` | `keywordprg` and local declaration search | LSP hover and definition when a server is attached; Vim behavior otherwise |
| `errorformat` | Scanf-like format strings | Regex patterns with named groups ([§15](#15-quickfix-grep-and-make)) |
| `%` in shell commands | Inserted unquoted | Inserted shell-quoted ([§7.6](#76-shell-commands-and-filters)) |
| `:help` | Vim's documentation | via's own documentation |
| Folding | Available | Deferred beyond 1.0 |

Each deviation is documented in via's user-facing help as it is implemented.

---

## 7. Ex Commands, Search, and Substitute

### 7.1 Parsing

The grammar is `:[range]command[!] [arguments] [| next-command]`.

- **Addresses:** `{N}`, `.`, `$`, `%`, `'{mark}`, `/{pattern}/`, `?{pattern}?`, `\/`, `\?`,
  `\&`, with `+{N}`/`-{N}` offsets, separated by `,` or `;` (which moves the cursor between
  addresses), plus `'<,'>` for the last Visual selection.
- **Command lookup** uses a registry of `CommandSpec { name, minimal_abbreviation,
  range_kind, accepts_bang, argument_kind, handler }`, so `:s`, `:su`, and `:substitute`
  resolve as in Vim.
- **`|` chaining** follows Vim's rules: commands such as `:normal`, `:g`, and `:!` take `|` as
  part of their argument.
- Errors use Vim's messages and numbers where an equivalent exists (for example
  `E492: Not an editor command`), which keeps them searchable and familiar.

### 7.2 Initial command set

| Category | Commands |
|----------|----------|
| Files and buffers | `:e[dit]` `:ene[w]` `:w[rite]` `:sav[eas]` `:up[date]` `:wa[ll]` `:r[ead]` `:q[uit]` `:qa[ll]` `:wq` `:x[it]` `:xa[ll]` `:ls` `:b[uffer]` `:bn[ext]` `:bp[revious]` `:bd[elete]` `:bw[ipeout]` `:bad[d]` `:f[ile]` `:checkt[ime]` `:recover` |
| Editing | `:d[elete]` `:y[ank]` `:pu[t]` `:m[ove]` `:t` `:co[py]` `:j[oin]` `:>` `:<` `:norm[al]` `:s[ubstitute]` `:&` `:&&` `:g[lobal]` `:v[global]` `:sor[t]` `:ret[ab]` `:le[ft]` `:ri[ght]` `:ce[nter]` |
| Undo | `:u[ndo]` `:red[o]` `:undol[ist]` `:earlier` `:later` |
| Search | `:noh[lsearch]` |
| Marks and registers | `:ma[rk]` `:k` `:marks` `:delm[arks]` `:reg[isters]` `:di[splay]` `:ju[mps]` `:changes` |
| Windows and tabs | `:sp[lit]` `:vs[plit]` `:new` `:vne[w]` `:on[ly]` `:clo[se]` `:res[ize]` `:vert[ical]` `:tabnew` `:tabe[dit]` `:tabc[lose]` `:tabo[nly]` `:tabn[ext]` `:tabp[revious]` `:tabm[ove]` `:cd` `:tcd` `:lcd` `:pw[d]` |
| Options and mappings | `:se[t]` `:setl[ocal]` `:setg[lobal]` `:map` `:nmap` `:vmap` `:xmap` `:omap` `:imap` `:cmap` and their `noremap`/`unmap` forms, `:colo[rscheme]` |
| Shell | `:!` `:r !` `:{range}!` `:w !` `:sh[ell]` |
| Diff | `:difft[his]` `:diffs[plit]` `:diffo[ff]` `:diffu[pdate]` `:diffg[et]` `:diffpu[t]` |
| Quickfix | `:gr[ep]` `:mak[e]` `:cope[n]` `:ccl[ose]` `:cn[ext]` `:cp[revious]` `:cfir[st]` `:cla[st]` `:cc` `:col[der]` `:cnew[er]` `:cdo` `:cfdo` and the location-list equivalents (`:lgrep`, `:lopen`, `:lnext`, ...) |
| Information | `:mes[sages]` `:h[elp]` `:ve[rsion]` |
| via features | `:Tree`, `:Pick`, `:Lsp`, `:Git`, `:Agent`, `:Remote`, `:Container`, `:Config`, `:Trust` (see [Appendix A](#appendix-a-default-key-bindings-for-via-features)) |

via-specific commands are capitalized and take subcommands (D28). Vim reserves capitalized
names for user-defined commands, so this avoids collisions with Vim's built-in commands and
their abbreviations (for example, Vim's `:files` is a synonym of `:ls`).

### 7.3 Command-line mode

- Editing keys: `<C-b>` `<C-e>` `<C-w>` `<C-u>` `<C-h>` `<C-r>{register}` `<C-r><C-w>`
  `<C-r><C-a>` `<C-v>`, cursor keys, `<Up>`/`<Down>` history filtered by the typed prefix.
- Separate histories for `:`, `/`, and `?`, persisted ([§18](#18-persistent-state)).
- `<Tab>` completion with a wildmenu popup for commands, subcommands, options and their values,
  file paths (through the current environment), buffers, registers, help topics, color schemes,
  agent names, and SSH host aliases.

### 7.4 Search

Patterns follow `AGENTS.md` §10.1. The pipeline:

1. **Validate** the pattern against the Perl-compatible subset; reject constructs whose meaning
   differs from Perl or that are not Perl syntax.
2. **Build** with `RegexBuilder`: `multi_line(true)`, `crlf(true)`, a `backtrack_limit`, and
   case-insensitivity from `ignorecase`/`smartcase` (smartcase: an uppercase letter in the
   pattern makes it case-sensitive). `(?i)` and `(?-i)` override per pattern.
3. **Cache** compiled patterns by text and flags.

**Execution.** fancy-regex searches contiguous text (`str` or bytes), but buffers are ropes.
The search worker therefore materializes a contiguous `String` copy of the snapshot, cached per
buffer revision and dropped when idle. Memory cost is about one extra copy of each searched
buffer. Buffers under 1 MiB are searched synchronously so `n` is instantaneous; larger buffers
are searched in the background with a status-line indicator, cancellation, and `wrapscan`.

**Search offsets** (`/pat/e+1`, `/pat/;/next/`) are supported. **Incremental search** runs on
each keystroke in the background ("latest wins"); **hlsearch** highlights matches in the visible
lines, with the searched window extended so that matches crossing its edges are found.

Matching errors (backtrack limit exceeded) and compile errors are reported as messages with the
pattern and position; they never panic.

### 7.5 Substitute and global

- `:[range]s/{pattern}/{replacement}/[flags]` with flags `g`, `c`, `i`, `I`, `n`, `e`, `&`,
  and the `gdefault` option. `:&`, `:&&`, `&`, and `g&` repeat substitutions.
- Replacement strings use fancy-regex's `Expander` syntax and are checked with
  `Expander::check` before any change is made, with hints for Perl forms (`AGENTS.md` §10.1).
- Because patterns can span lines, a substitution runs over the contiguous text of the range.
  Without `g`, only the first match starting on each line is replaced, matching Vim.
- **Confirm mode** (`c`) highlights each match and asks `y/n/a/q/l/<C-e>/<C-y>`.
- All replacements of one command form a single transaction and undo step.
- `:g/{pattern}/{command}` and `:v` first mark matching lines, then run the command (default
  `:p`) on each line still present, adjusting marks as lines change; the whole command is one
  undo step.
- `:sort` supports `!`, `i`, `n`, `f`, `x`, `o`, `b`, `u`, `r`, and a `/pattern/`.

### 7.6 Shell commands and filters

- The `shell` option defaults to `$SHELL` in the buffer's environment (falling back to
  `/bin/sh`).
- `:!{cmd}` and `:sh` suspend the TUI and run with the real terminal, as Vim does. In a
  remote environment, they run through an interactive SSH session (`ssh -t` over the
  multiplexed connection) or `docker exec -it`.
- `:{range}!{filter}`, `:r !{cmd}`, and `:w !{cmd}` run without a terminal, with captured
  input and output, cancellable with `<C-c>`; filter output replaces the range in one undo step.
- Shell commands are the one place where via runs text through a shell, because the user wrote
  that text as shell code. Special characters that via expands into the command (`%`, `#`) are
  inserted shell-quoted, unlike Vim, so file names containing spaces or metacharacters cannot
  inject shell syntax.

---

## 8. Windows, Tabs, and Rendering

### 8.1 Layout model

```text
Editor
├── buffers: SlotMap<BufferId, Buffer>
├── windows: SlotMap<WindowId, Window>
│     Window { buffer, cursor, curswant, top_line, left_col, options,
│              jump_list, location_list, diff_group }
├── tabs: Vec<TabPage>, current tab
│     TabPage { layout: SplitTree<WindowId>, focus: WindowId,
│               working_dir: Location }
├── panels: file tree (left), agent pane (right); visible in every tab
├── overlays: picker, completion menu, hover, signature help,
│             hunk preview, confirmation prompts
└── command line and message area
```

- The split tree is a binary tree of horizontal and vertical splits with size ratios, as in
  Vim; `<C-w>=` equalizes.
- Each tab page has a working directory that is a `Location`, so one tab can work on a local
  project and another on an SSH host (`:tcd`).
- The quickfix list, help, agent transcript, and agent prompt are ordinary buffers shown in
  windows, so Vim motions, search, and yank work in them.
- Panels contain windows too: the agent pane holds the transcript window and the prompt
  window; the file tree panel holds the tree view.

**Window and tab commands:** the `<C-w>` family (`s` `v` `n` `c` `o` `q` `w` `W` `h` `j` `k`
`l` `t` `b` `p` `x` `r` `R` `H` `J` `K` `L` `T` `=` `+` `-` `<` `>` `_` `|`), `gt`, `gT`,
`{N}gt`, `<C-^>`, and the ex commands in [§7.2](#72-initial-command-set).

### 8.2 Rendering pipeline

Rendering is a pure function of editor state (`AGENTS.md` §8.4). Each frame:

1. **Layout:** compute rectangles for panels, the split tree, status lines, the tab line, and
   the command line.
2. **View building:** for each visible window, walk only the visible lines of the buffer
   snapshot: expand tabs, apply wrapping (`wrap`, `linebreak`, `showbreak`), convert control
   characters to visible forms, and merge highlight layers.
3. **Drawing:** custom ratatui widgets write into the frame buffer; ratatui sends only the
   cells that changed.
4. **Cursor:** place the terminal cursor and set its shape per mode (block, bar, underline).

**Highlight layers** (later layers win where they set a property):

| Order | Layer |
|-------|-------|
| 1 | Base text (`Normal`) and `cursorline` background |
| 2 | Syntax (tree-sitter captures) |
| 3 | Diff mode and Git change backgrounds |
| 4 | Diagnostics underlines |
| 5 | Search matches (`hlsearch`), then the current incremental-search match |
| 6 | Matching bracket |
| 7 | Visual selection |

**Gutter:** sign column (diagnostic signs take priority over Git signs, which take priority
over marks), then line numbers (`number`, `relativenumber`, or both).

**Long lines:** only the visible part of a line is processed; highlighting stops at
`synmaxcol` (default 3000) display columns.

**Redraw policy:** state changes set dirty flags; the loop renders once per event batch, and
at most once per frame interval.

### 8.3 Status line, tab line, messages

- The default status line shows: mode, environment prefix (`[ssh:host]`, `[ctr:name]`), file
  name, modified and read-only flags, Git branch, diagnostic counts, language server status,
  file type, encoding and file format, and position. It is configurable from a fixed set of
  named components.
- The tab line appears when there are two or more tab pages.
- Messages appear in the command-line area; long messages open a scrollable message view
  instead of Vim's "Press ENTER" prompt; `:messages` shows history.

### 8.4 Themes

- Themes are TOML files mapping highlight group names to styles (`fg`, `bg`, `underline`,
  `bold`, `italic`, `reverse`).
- Group names follow Vim's (`Normal`, `Comment`, `LineNr`, `CursorLine`, `Search`,
  `Visual`, `DiffAdd`, `DiffChange`, `DiffDelete`, `DiffText`, ...), so existing color schemes
  translate easily.
- tree-sitter capture names (`@keyword.function`) map to styles with fallback by dotted prefix
  (`@keyword.function` → `@keyword`), the convention used by Neovim.
- Built-in themes: dark, light, and a 16-color theme. Color depth is detected (true color via
  `COLORTERM`, otherwise 256 or 16 colors) and theme colors are downsampled.
- `:colorscheme {name}` switches themes; configuration can override individual groups.

### 8.5 Terminal features

| Feature | Use |
|---------|-----|
| Alternate screen, raw mode | Full-screen UI; restored on exit, suspend, crash |
| Bracketed paste | Paste as one undoable insert |
| Focus events | Trigger external-change checks (`checktime`) |
| Mouse | Click to place the cursor or focus a window, drag to select or resize, wheel to scroll (`mouse` option) |
| Kitty keyboard protocol | Distinguish ambiguous key combinations when supported |
| Cursor shape | Per-mode shapes |
| Terminal title | `title` option |
| OSC 52 | Clipboard over SSH |

---

## 9. Syntax Highlighting and Language Support

### 9.1 Language registry

Each language definition includes: name, file name patterns and extensions, shebang
interpreters, tree-sitter grammar, queries, comment tokens, indentation defaults, language
servers, project root markers, and an optional formatter command. Built-in definitions can be
overridden or extended in configuration (`[languages.<name>]`).

**Detection order:** `:set filetype=` > configured patterns > built-in file names and globs >
extensions > shebang line > plain text. Modelines are not used for detection by default.

### 9.2 tree-sitter integration

- **Grammars are compiled into the binary** (D20) from grammar crates, each behind a Cargo
  feature, with a default set enabled. Loading grammars from shared libraries at runtime would
  require `unsafe` code, which `AGENTS.md` §6.3 prohibits without approval.
- **Proposed initial grammar set:** Rust, C, C++, Python, JavaScript, TypeScript and TSX, Go,
  Java, Bash, JSON, TOML, YAML, Markdown (block and inline), HTML, CSS, Lua, Make, Dockerfile,
  diff, and Git commit messages. Each must have a maintained crate compatible with the
  tree-sitter version in use; the final list is confirmed during M3.
- **Queries** (`highlights.scm`, `injections.scm`, `locals.scm`) come from the grammar crates
  where they ship them; otherwise they are vendored under `runtime/queries/<language>/` and
  embedded with `include_str!`.
- **Incremental parsing** happens in a syntax worker. It receives snapshots plus the change
  records from [§5.3](#53-edits-transactions-and-change-sets), applies them to the previous tree
  with `Tree::edit`, and reparses by reading chunks directly from the rope. The new tree
  (cheap to clone) goes back to the core tagged with its revision.
- **Highlighting** runs highlight queries only over the visible byte ranges of each window, and
  caches the spans per window and revision.
- **Injections** (code fences in Markdown, `<script>` in HTML) are parsed as additional layers
  for configured language pairs.

### 9.3 Safeguards

- tree-sitter is disabled for files above a configurable size (default 10 MiB) or whose longest
  line exceeds a limit; those files display as plain text with a message.
- Parses use tree-sitter's progress callback to stop work that exceeds a time budget or has
  become stale.

### 9.4 Indentation

In 1.0: `autoindent` copies the previous line's indentation; `smartindent`-style rules indent
after an opening bracket; `=` and `gq` use LSP formatting or external programs
([§6.4](#64-command-catalog)). tree-sitter indentation queries are deferred.

---

## 10. Environments: Local, SSH, and Devcontainers

### 10.1 The environment abstraction

All file access and process creation goes through the `Environment` trait, even for local
files. Building on this from the first milestone keeps remote support from becoming a retrofit.

```rust
/// A place where files live and processes run.
///
/// Implementations exist for the local machine, SSH hosts, and containers.
pub trait Environment: Send + Sync + std::fmt::Debug {
    /// The identifier used in locations and the status line.
    fn id(&self) -> &EnvId;

    /// Reads a whole file.
    ///
    /// # Errors
    ///
    /// Returns [`EnvError`] if the file cannot be read or the connection fails.
    fn read_file<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<Bytes, EnvError>>;

    /// Writes a file atomically, preserving permissions (see §5.6).
    fn write_file<'a>(&'a self, path: &'a EnvPath, data: Bytes, options: WriteOptions)
        -> BoxFuture<'a, Result<FileStat, EnvError>>;

    fn stat<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<FileStat, EnvError>>;
    fn read_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<Vec<DirEntry>, EnvError>>;
    fn create_dir<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<(), EnvError>>;
    fn rename<'a>(&'a self, from: &'a EnvPath, to: &'a EnvPath)
        -> BoxFuture<'a, Result<(), EnvError>>;
    fn remove<'a>(&'a self, path: &'a EnvPath, kind: RemoveKind)
        -> BoxFuture<'a, Result<(), EnvError>>;
    fn canonicalize<'a>(&'a self, path: &'a EnvPath) -> BoxFuture<'a, Result<EnvPath, EnvError>>;

    /// Starts a process from an argument vector (never through a shell).
    fn spawn(&self, command: CommandSpec) -> BoxFuture<'_, Result<Child, EnvError>>;
}
```

- The trait returns boxed futures (`futures::future::BoxFuture`) so it can be used as a trait
  object: the editor holds environments of different kinds at the same time.
- `Location { env: EnvId, path: EnvPath }` identifies every file. `EnvPath` is an absolute
  POSIX path in that environment. Remote paths must be valid UTF-8 (see
  [§26](#26-risks)).
- `CommandSpec` holds a program, arguments, working directory, environment variables, and
  stdio configuration. There is no shell string.
- An `EnvRegistry` in the `app` layer creates environments on demand, shares them between
  buffers, and disconnects idle remote environments after a timeout.

**Naming remote files** (proposed; see [§27](#27-open-questions)):

| Form | Example |
|------|---------|
| SSH URL | `via ssh://alice@build-01:2222/home/alice/project/src/main.rs` |
| SSH, home-relative | `:e ssh://build-01/~/notes.md` |
| Container | `:e container://my-devcontainer/workspaces/project/README.md` |
| Relative to the tab's working location | `:e src/lib.rs` after `:tcd ssh://build-01/~/project` |

`:Remote ssh {host}` and `:Container attach {name}` open a new tab whose working location is
in that environment.

### 10.2 Local environment

- File operations use `tokio::fs`; processes use `tokio::process::Command`.
- `notify` watches open files and expanded directories of the file tree, with debouncing.

### 10.3 SSH environment

| Aspect | Design |
|--------|--------|
| Connection | `openssh` crate using the system `ssh` binary with native multiplexing (ControlMaster). Respects `~/.ssh/config`: host aliases, `ProxyJump`, identities, agents. |
| Host keys | `KnownHosts::Strict`: unknown or changed host keys fail with a message explaining how to verify the host with `ssh`. Verification is never disabled. |
| Authentication | Keys and agents work non-interactively. Interactive authentication (passwords, one-time codes, security-key touch) is an open question ([§27](#27-open-questions)). |
| File operations | SFTP over the multiplexed connection (`openssh-sftp-client`): read, write to a temporary file plus POSIX rename, stat, read directory, create, remove, resolve paths. |
| Processes | Commands run over the multiplexed connection. The `openssh` crate escapes each argument for the remote shell; via never concatenates remote command strings. |
| Change detection | No remote file watching. Checks run on focus, on buffer entry, before writes, and on a slow timer for visible buffers. |
| Latency | Every operation is asynchronous with progress shown in the status line; directories in the file tree load lazily; the fuzzy finder streams results. |
| Disconnects | The environment is marked disconnected; buffers keep their text (modified buffers are already in recovery files). Operations reconnect with backoff; `:Remote reconnect` forces it. |
| Remote tools | Language servers, `git`, grep and make jobs, and ACP agents run on the remote host. |

### 10.4 Devcontainer environment

| Aspect | Design |
|--------|--------|
| Discovery | `.devcontainer/devcontainer.json`, `.devcontainer.json`, or `.devcontainer/<name>/devcontainer.json` in the project root (local projects in 1.0). |
| Starting | `:Container up` runs `devcontainer up --workspace-folder <dir>` with the official Dev Containers CLI when it is installed, streams its log to a progress view, and reads the resulting JSON (container ID, remote user, remote workspace folder). If the CLI is missing, via shows how to install it; attaching still works. |
| Attaching | `:Container attach` lists running containers (devcontainers are recognized by the labels the CLI sets, such as `devcontainer.local_folder`) and opens a tab inside the chosen one. |
| Engine | The `docker` CLI by default; `podman` configurable. Using the CLI respects the user's engine configuration and contexts. |
| Processes | `docker exec -i [-u <user>] [-w <dir>] [-e K=V] <container> <argv...>`; arguments are passed directly, without a shell. |
| Files | If a path lies under a bind mount (from `docker inspect`), via maps it to the host path and uses local file access, including watching. Other paths use a fixed set of POSIX utilities through `exec`, passing paths as positional parameters (for example `sh -c 'cat > "$1"' sh <path>`), never interpolated into script text. |
| Path translation | Paths inside the container are the canonical paths for language servers, Git, and agents; host paths are used only for local I/O shortcuts. |

### 10.5 Process execution rules

- Processes are started from argument vectors. The only shell commands are those the user
  writes as shell code (`:!`, `shell`, `grepprg`, `makeprg`).
- Arguments that are file names are preceded by `--` where the program supports it.
- Child processes inherit the user's environment variables; via adds variables only from
  configuration and never logs their values.

---

## 11. Language Server Protocol Client

### 11.1 Server lifecycle

- **Configuration:** `[language_servers.<name>]` sets the command, arguments, environment,
  initialization options, settings, file types, and root markers. Built-in presets cover common
  servers (rust-analyzer, clangd, gopls, basedpyright, typescript-language-server,
  lua-language-server, bash-language-server, taplo, yaml-language-server, marksman). Presets
  only name commands; via installs nothing.
- **Instances** are keyed by (environment, server name, project root). The root is found by
  walking up from the file to the first root marker, through the environment.
- **Spawning** happens through the environment, so remote and container servers run where the
  code is. Server stderr goes to the log.
- **Restart:** a crashed server restarts with exponential backoff up to a limit;
  `:Lsp info`, `:Lsp restart`, `:Lsp stop`, and `:Lsp log` manage servers.
- **Shutdown** sends `shutdown` and `exit`, then kills the process after a timeout.

### 11.2 Transport and types

`lsp-types` provides protocol types and `async-lsp` provides the client main loop
(`MainLoop::new_client`) with JSON-RPC framing and concurrency (D19). Both are MIT-licensed
(`async-lsp` is MIT or Apache-2.0).

### 11.3 Positions

- via advertises `general.positionEncodings: ["utf-8", "utf-16"]` (LSP 3.17). With UTF-8,
  positions map directly to `(LineIdx, ByteCol)`.
- With UTF-16 (the protocol default), positions are converted through the line's text; the
  cost is proportional to line length.

### 11.4 Document synchronization

- `didOpen` when a buffer attaches; incremental `didChange` built from each change set, in
  order, with the buffer revision as the document version; `didSave` (with text if the server
  asks); `didClose`.
- Servers that only support full synchronization receive the full text, debounced.
- Every request records the (buffer, revision) it was made for; responses for older revisions
  are dropped or mapped forward.

### 11.5 Features and default keys

Default keys follow Neovim's LSP defaults, which many Vim users already know.

| Feature | Default key / command |
|---------|-----------------------|
| Hover | `K` |
| Go to definition / declaration | `gd` / `gD` |
| Go to type definition | `grt` |
| Go to implementation | `gri` |
| References (to quickfix) | `grr` |
| Rename | `grn` |
| Code actions (picker) | `gra` |
| Document symbols (picker) | `gO` |
| Workspace symbols (picker) | `:Pick symbols` |
| Signature help | `<C-s>` in Insert mode |
| Completion | Automatic on trigger characters; `<C-x><C-o>` |
| Next / previous diagnostic | `]d` / `[d` |
| Diagnostic detail | `<C-w>d` |
| Diagnostics to location list | `:Lsp diagnostics` |
| Format buffer / range | `:Lsp format`, `gq`, `=` |

- **Completion:** a popup menu with kind, detail, and documentation (resolved lazily); snippets
  are inserted as plain text with placeholders removed in 1.0.
- **Rename and workspace edits:** applied to buffers (opening unloaded files as hidden
  buffers), one undo step per buffer, leaving files modified for the user to write with `:wa`.
- **Diagnostics:** sign-column markers, underlines, optional end-of-line text, a detail popup,
  and location lists. Pull diagnostics (3.17) are used when the server supports them.
- **Server-initiated requests:** `window/showMessage` and `window/showMessageRequest` (prompts),
  `workspace/applyEdit`, `workspace/configuration` (from config), `client/registerCapability`
  (including file watching for local environments), and `$/progress` (status line).
- **Robustness:** request timeouts, `$/cancelRequest` when a newer request supersedes an older
  one, and errors shown as messages.

---

## 12. Git Integration

### 12.1 Approach

via runs the `git` command-line program in the buffer's environment (D18). This gives the same
behavior locally, over SSH, and in containers without a Git library on each side, and respects
the user's Git configuration, hooks, and file system monitors. If `git` is missing in an
environment, Git features are disabled there with a message.

| Need | Command |
|------|---------|
| Repository root | `git rev-parse --show-toplevel` |
| Status, branch, ahead/behind | `git status --porcelain=v2 --branch -z` |
| Index version of a file | `git show :<repo-relative-path>` |
| Line blame (including unsaved edits) | `git blame --porcelain -L <n>,<n> --contents - -- <path>` with the buffer text on stdin |

### 12.2 Features

- **Status:** file tree decorations, buffer status in the status line, and branch with
  ahead/behind counts. Refreshed after writes, on focus, after shell commands, when `.git/index`
  or `HEAD` changes (local), and on a slow timer (remote).
- **Change signs:** the index version of each open file is diffed against the buffer snapshot
  with `imara-diff` in the background, debounced after edits; added, changed, and deleted lines
  get signs.
- **Hunks:** `]h`/`[h` move between hunks; `:Git hunk preview` shows the hunk in a popup;
  `:Git hunk reset` restores the index version of the hunk into the buffer (undoable).
- **Blame:** `:Git blame` shows author, date, and summary for the current line; an option
  shows it automatically at the end of the cursor line.
- **Diff against the index:** `:Git diff` opens a diff-mode split with the index version in a
  read-only buffer.
- **Conflicts:** files with merge conflicts are marked in the tree, and conflict markers are
  highlighted.

Staging, committing, and history views are deferred (D15).

---

## 13. Diff Mode

- **Entry points:** `via -d file1 file2 [file3 [file4]]`, `:diffthis`, `:diffsplit`,
  `:diffoff`, `:diffupdate`.
- **Algorithm:** `imara-diff` histogram line diff, plus a character-level diff within changed
  lines for `DiffText` highlighting. `diffopt` supports `iwhite`, `iwhiteall`, `icase`,
  `filler`, `context:{n}`, and `algorithm:{myers|histogram}`.
- **Display:** filler lines keep corresponding lines aligned; `scrollbind` and `cursorbind`
  keep windows in step; unchanged regions longer than the context are collapsed into a single
  summary line that can be expanded. This is specific to diff mode and does not require
  general folding.
- **Commands:** `]c`/`[c` move between changes; `do`/`dp` and `:diffget`/`:diffput` move
  changes between buffers.
- **Updating:** diffs recompute in the background after edits, debounced.

Diff mode is reused for reviewing agent changes ([§16](#16-ai-agent-pane)), comparing recovery
files with files on disk ([§5.7](#57-crash-recovery)), and comparing with the Git index
([§12](#12-git-integration)).

---

## 14. File Browser and Fuzzy Finder

### 14.1 File tree sidebar

- Toggled with `:Tree` (or `:Tree toggle`); `:Tree reveal` expands to and selects the current
  file. Shown on the left, in every tab page, rooted at the tab's working location.
- Directories load lazily through the environment. `.gitignore` rules are applied with the
  `ignore` crate's gitignore matcher, built from the ignore files' contents (read through the
  environment, so it works remotely).
- Entries show Git status and, optionally, diagnostic counts.

| Key | Action |
|-----|--------|
| `<CR>`, `o` | Open file or toggle directory |
| `s`, `v`, `t` | Open in horizontal split, vertical split, new tab |
| `a` | Create a file or directory (a trailing `/` creates a directory) |
| `r` | Rename or move |
| `d` | Delete (with confirmation) |
| `c`, `p` | Copy, paste |
| `y` | Yank the path |
| `R` | Refresh |
| `H`, `I` | Toggle hidden files, toggle ignored files |
| `-`, `C` | Go to parent, make the directory under the cursor the root |

Rename and delete keep open buffers consistent: renamed files keep their buffers; deleting a
file with an open modified buffer asks first.

### 14.2 Fuzzy finder

- An overlay with an input line, a result list with match highlights, and a preview pane
  (syntax highlighted, read through the environment).
- Matching uses `nucleo` (D21) in a worker task, with results streamed as sources produce them.

| Source | Command | Notes |
|--------|---------|-------|
| Files | `:Pick files` | Local: parallel walk with the `ignore` crate. Remote: `git ls-files`, else `rg --files`, else `find`, run in the environment. |
| Buffers | `:Pick buffers` | |
| Recent files | `:Pick recent` | From persistent state |
| Live grep | `:Pick grep` | Runs `grepprg` on each query change, latest wins |
| Document / workspace symbols | `:Pick symbols` | LSP |
| Commands | `:Pick commands` | Ex commands and via actions |
| Quickfix | `:Pick quickfix` | |
| Help topics | `:Pick help` | |

`<CR>` opens the selection; `<C-s>`, `<C-v>`, and `<C-t>` open it in a split, vertical split,
or tab; `<C-q>` sends all results to the quickfix list.

---

## 15. Quickfix, :grep, and :make

- **Lists:** one quickfix list per editor and one location list per window, each with a stack
  of up to 10 previous lists (`:colder`, `:cnewer`).
- **Entries:** location, line, column, end position (optional), type (error, warning, info,
  note), and text. The quickfix window is a buffer with its own syntax.
- **`:grep`** runs `grepprg` in the current environment. Default: `rg --vimgrep --smart-case`
  when `rg` is available, else `grep -rn`.
- **`:make`** runs `makeprg` (default `make`) in the current environment; output streams into
  a job view and is parsed when it ends (or incrementally).
- **Error formats** (D30): instead of Vim's scanf-like `errorformat`, formats are regex
  patterns (validated like search patterns) with named groups `file`, `line`, `col`,
  `end_line`, `end_col`, `type`, and `message`. Built-in formats cover `file:line:col:text`
  (vimgrep), GCC/Clang, rustc/cargo (`--message-format=short`), Go, Python tracebacks, and
  TypeScript. Users add formats in configuration.
- **Jobs** run asynchronously, can be cancelled (`:Job stop` or `<C-c>` in the job view), and
  never block the UI.
- LSP references and diagnostics can populate lists.

---

## 16. AI Agent Pane

### 16.1 Model

`via` is an ACP client (D14). It speaks the stable ACP protocol version 1 over JSON-RPC on the
agent's stdin and stdout, using the official Rust SDK, the `agent-client-protocol` crate
(Apache-2.0). Agents bring their own models, authentication, and tools; via provides the
user interface, file access (including unsaved buffer contents), terminals, and permission
prompts.

**Presets** (each can be overridden or extended in configuration):

| Agent | Command | Requirements | Authentication |
|-------|---------|--------------|----------------|
| Google Antigravity | `agy acp` | Antigravity CLI | Google account; sign in once with `agy` or `agy acp --login` |
| Claude (Anthropic) | `claude-agent-acp` | npm package `@agentclientprotocol/claude-agent-acp`, Node.js 22 or newer | Handled by the adapter (for example, an Anthropic API key) |

Any other ACP agent can be added with `[agents.<name>]` in configuration.

### 16.2 Where agents run

An agent runs in the same environment as the project it works on (D24): locally, on the SSH
host, or inside the container, launched through `Environment::spawn` with the project root as
its working directory. This matters because agents also use their own tools (searching,
reading files, running programs) in the directory they are given; an agent running locally
against a remote project would see the wrong file system. As a consequence, the agent and its
credentials must be available in that environment (see [§27](#27-open-questions)).

### 16.3 Protocol usage

| ACP message | via behavior |
|-------------|--------------|
| `initialize` | Advertise client capabilities: `fs.readTextFile`, `fs.writeTextFile`, `terminal`. |
| `authenticate` | When the agent requires it, offer the agent's authentication methods; methods that need a browser or terminal run with the TUI suspended. |
| `session/new` | Working directory is the project root in the agent's environment. |
| `session/load`, `session/resume` | Used when the agent advertises support, to continue earlier sessions. |
| `session/prompt` | Text plus context attachments as resource links or embedded resources. |
| `session/update` | Render message chunks, thoughts, plans, tool calls and their updates, diffs, available commands, and mode changes. |
| `session/request_permission` | Show the agent's options (allow once, allow always, reject) in a prompt in the pane. |
| `session/cancel` | Sent by `<C-c>` in the pane or `:Agent cancel`. |
| `session/set_mode` | `:Agent mode {mode}` when the agent offers modes. |
| `fs/read_text_file` | Serve the buffer's current text (including unsaved changes) if the file is open; otherwise read through the environment. Honors `line` and `limit`. |
| `fs/write_text_file` | Apply to the buffer, not the disk (see [§16.5](#165-reviewing-agent-changes)). |
| `terminal/create`, `terminal/output`, `terminal/wait_for_exit`, `terminal/kill`, `terminal/release` | Run the command in the project environment from an argument vector, stream output into the pane, enforce the output byte limit. Requires confirmation unless allowed for the session. |

### 16.4 Pane layout and interaction

```text
┌ Agent: claude ── session 2 ── mode: default ── ● working ┐
│ ## You                                                   │
│ Explain why parse_count fails on "0".                    │
│ ## claude                                                │
│ The precondition count > 0 is violated...                │
│ ▸ Read src/grammar.rs                       completed    │
│ ▸ Edit src/grammar.rs           3 changes  [review: gr]  │
│ ▸ Run: cargo test grammar       awaiting permission      │
│   [a] allow once  [A] always  [r] reject                 │
├──────────────────────────────────────────────────────────┤
│ Context: src/grammar.rs:10-42 (selection)                │
│ > Now add a regression test._                            │
└──────────────────────────────────────────────────────────┘
```

- The pane is a right-hand panel with a **transcript** (a read-only buffer: Vim motions,
  search, and yank all work) and a **prompt** (an editable buffer with full Vim editing).
- `<CR>` in Normal mode in the prompt (or `:Agent send`) sends; Insert-mode `<CR>` inserts a
  newline.
- **Context:** `:Agent add` attaches the current buffer; `:'<,'>Agent add` attaches a
  selection; `:Agent add diagnostics` attaches the buffer's diagnostics. Attachments appear
  above the prompt and are sent as resources.
- **Sessions:** `:Agent new [agent]`, `:Agent sessions` (picker), `:Agent cancel`,
  `:Agent stop`. Several agents can run; the pane shows one session at a time.
- **Rendering:** a Markdown subset (headings, emphasis, lists, block quotes, code blocks with
  syntax highlighting), tool call cards with status, and plan checklists. All agent text is
  sanitized: control characters are shown visibly, never sent to the terminal.

### 16.5 Reviewing agent changes

```mermaid
sequenceDiagram
    participant A as Agent
    participant V as via (ACP client)
    participant B as Buffer
    participant U as User
    A->>V: session/request_permission (edit src/lib.rs)
    V->>U: prompt in pane
    U-->>V: allow once
    V-->>A: selected option
    A->>V: fs/write_text_file (src/lib.rs, new content)
    V->>B: apply as one transaction (marked "agent turn 3")
    V-->>A: success
    V->>U: card "3 changes - review"
    U->>V: review (gr)
    V->>U: diff mode: pre-turn snapshot vs buffer
    U->>V: accept (or reject = undo turn)
    U->>V: :w (writes to disk)
```

- Agent writes change buffers, never the disk (D25). Each write becomes a transaction tagged
  with the agent turn; files not yet open are loaded as buffers first.
- Reviewing opens diff mode comparing the snapshot from before the turn with the current
  buffer. The user can keep everything, revert everything (one undo step per file), or move
  individual hunks with `do`/`dp`.
- Files reach the disk only when the user writes them (`:w`, `:wa`, or "accept and write").
- Configuration can relax this per agent: `review = "auto-accept"` keeps changes without a
  review prompt, but they still go to buffers, not disk. The default is `review = "always"`.

### 16.6 Failure handling

- Missing agent program: a message names the command and how to install it.
- Protocol version mismatch: reported with both versions.
- Agent process exit: the session is marked ended, its stderr tail is shown, and
  `:Agent restart` starts a new process (and loads the session if the agent supports it).
- Hung requests: cancellable from the pane; via never blocks the editor waiting for an agent.

---

## 17. Configuration

### 17.1 Files and precedence

| Priority (low to high) | Source |
|------------------------|--------|
| 1 | Built-in defaults |
| 2 | User configuration: `$XDG_CONFIG_HOME/via/config.toml` (default `~/.config/via/config.toml` on Linux and macOS) |
| 3 | Project configuration: `.via/config.toml` in the project root, only when the project is trusted |
| 4 | Command-line options |
| 5 | Runtime changes with `:set` and `:map` |

Base directories are resolved with the `etcetera` crate using the XDG strategy on both Linux
and macOS.

**Project trust** (D29): a project configuration can set language server and agent commands,
which run code. via therefore ignores `.via/config.toml` until the user runs `:Trust` for that
project root (in that environment). Trust decisions are stored in persistent state and can be
revoked with `:Trust revoke`.

### 17.2 Structure

| Section | Contents |
|---------|----------|
| `[editor]` | Option defaults by Vim name (`tabstop`, `number`, `ignorecase`, ...) |
| `[keymap.<mode>]` | Mappings per mode (`normal`, `insert`, `visual`, `select`, `operator`, `command`), Vim key notation; values are key sequences or `{ action = "...", remap = false }` |
| `leader` | The `<Leader>` key (default `\`, as in Vim) |
| `[theme]` | Theme name and highlight group overrides |
| `[languages.<name>]` | File patterns, indentation, comment tokens, servers, formatter |
| `[language_servers.<name>]` | Command, arguments, environment, settings, root markers |
| `[agents.<name>]` | Command, arguments, environment variables, review policy |
| `[git]` | Enable signs, blame display |
| `[grep]`, `[make]` | Programs and error formats |
| `[remote]` | Idle disconnect timeout, polling interval |
| `[container]` | Engine (`docker` or `podman`), `devcontainer` CLI path |
| `[files]` | Recovery, large-file limits |
| `[log]` | Log level |

[Appendix B](#appendix-b-example-configuration) has a complete example.

### 17.3 Validation

- Parsed with `serde` and the `toml` crate, rejecting unknown keys (`deny_unknown_fields`), so
  typos are reported rather than ignored.
- Errors include the file, line, column, and the key path, and appear as messages after
  startup; valid parts of the file still apply.
- `:Config edit` opens the user configuration; `:Config reload` reloads it.

---

## 18. Persistent State

| Data | Location | Format |
|------|----------|--------|
| Registers (except `+`, `*`), global and file marks, last positions, jump lists, change lists, command and search history, recent files, trusted projects | `$XDG_STATE_HOME/via/state.json` | Versioned JSON |
| Undo trees | `$XDG_STATE_HOME/via/undo/<hash of location>` | Versioned serde format (see [§27](#27-open-questions)) |
| Recovery files | `$XDG_STATE_HOME/via/recovery/` | Versioned JSON with the text snapshot |
| Logs | `$XDG_STATE_HOME/via/log/` | Text |
| Caches | `$XDG_CACHE_HOME/via/` | Implementation-defined |

- **Concurrency:** several via instances can run at once. On write, each instance re-reads the
  state file and merges entries by timestamp (as Vim's viminfo/Neovim's shada do), then writes
  atomically.
- **Privacy:** state files are created with mode 0600; registers can contain secrets. Option
  `persist.registers = false` disables saving registers. Clipboard registers are never saved.
- **Limits:** history and register sizes are bounded (Vim's `history` and `shada`-style limits).

---

## 19. Logging and Diagnostics

- `tracing` with `tracing-appender` writes rotating logs to the state directory. The level comes
  from configuration, `--log-level`, or the `VIA_LOG` environment variable (default `warn`).
- User-facing messages go to the message area and `:messages`, not the log, and vice versa.
- Logs never contain file contents, credentials, or agent conversation text at default levels;
  traces that include them require the `trace` level.
- On panic, via's hook writes recovery files for modified buffers and a crash report (backtrace,
  version, recent log lines) to the state directory; ratatui's hook restores the terminal.
- `:Lsp log` and `:Agent log` show the captured stderr of language servers and agents.

---

## 20. Error Handling

- Each module defines an error enum with `thiserror`; the crate-level `Error` aggregates them
  with `#[from]` conversions (`AGENTS.md` §6.1).
- Errors become user messages at the boundary between services and the core. A failed effect
  never crashes the editor or discards buffers.
- Messages follow Vim's style and numbers where an equivalent exists (`E37: No write since
  last change`), and otherwise use a `via:` prefix with the failing operation, its target, and
  the cause.
- Contract violations are bugs. Because they panic, the panic hook
  ([§19](#19-logging-and-diagnostics)) writes recovery files first, so even a bug does not lose
  work.

---

## 21. Security Model

| Threat | Mitigation |
|--------|------------|
| Terminal escape sequences in file contents, file names, Git/LSP output, agent text | Control characters are displayed visibly; all output goes through ratatui ([§5.2](#52-coordinates), `AGENTS.md` §8.4). |
| Code execution from opened files | Modelines are off by default; project configuration is ignored until trusted ([§17.1](#171-files-and-precedence)). |
| Shell injection through file names | Processes start from argument vectors; `--` before file names; shell commands quote expanded names ([§7.6](#76-shell-commands-and-filters), [§10.5](#105-process-execution-rules)). |
| Man-in-the-middle on SSH | Strict host-key checking; never disabled ([§10.3](#103-ssh-environment)). |
| Agents modifying files or running commands without consent | Permission prompts; agent writes go to buffers and are reviewed; commands require confirmation ([§16](#16-ai-agent-pane)). |
| Prompt injection through files an agent reads | Agents cannot act without the user's permission flow; via does not auto-approve on the agent's behalf. |
| Credential leakage | via never stores provider credentials (agents do); environment variable values and conversation text are excluded from logs; state files are 0600. |
| Data loss from failed writes | Atomic save with temporary file and rename; in-place writes keep a backup until success ([§5.6](#56-loading-and-saving-files)). |
| Pathological regular expressions | Backtrack limit; searches run off the UI thread and are cancellable. |
| Vulnerable dependencies | `cargo audit` in the pre-commit hook and CI. |
| Vulnerability disclosure | Private reporting per `SECURITY.md`. |

---

## 22. Performance

| Technique | Where |
|-----------|-------|
| O(1) rope clones for snapshots | Background parsing, search, diff, Git hunks, recovery writes |
| Viewport-only work | Rendering, highlight queries, `hlsearch` |
| Incremental parsing and LSP sync | tree-sitter edits; `didChange` ranges |
| Latest-wins cancellation | Incremental search, fuzzy matching, completion, live grep |
| Debouncing | Git hunks (after edits), diff updates, full-sync LSP servers |
| Event batching | One render per batch of events |
| Bounded channels | Backpressure between services and the core |
| Lazy start | Services start after the first frame |
| Size safeguards | Large files skip tree-sitter; long lines stop at `synmaxcol` |

**Benchmarks** (added in M1-M3): rope editing and undo, rendering a full screen of highlighted
text, search over large buffers, startup time, and keystroke-to-frame latency measured with a
scripted terminal session. The benchmarking crate needs approval as a dev-dependency.

---

## 23. Testing Strategy

| Level | Approach |
|-------|----------|
| Unit tests | In each module, per `AGENTS.md` §13. |
| Editing tests | A table-driven harness: initial text with a cursor marker, keys, expected text and cursor (`"hello \|world" + "dw" => "hello \|"`). Covers every command in [§6.4](#64-command-catalog), counts, registers, and motion-type edge cases. |
| Vim differential tests | The same cases replayed in real Vim (`vim -Nu NONE -es` driving keys), comparing results. Run when `vim` is installed (always in CI); intentional deviations are listed explicitly. |
| Property tests (`proptest`) | Undo after any transaction sequence restores the original; applying a change set and mapping positions is consistent; encode/decode round-trips bytes; ex parser never panics. |
| Contract tests | Each important contract has a `#[should_panic]` test (`AGENTS.md` §7.5). |
| Rendering tests | Draw into ratatui's `TestBackend` and compare with snapshots (`insta`). |
| Service tests | Fake environments (in-memory file system, scripted processes), a fake language server, and a fake ACP agent built with the ACP SDK's agent role. |
| Remote integration tests | An SSH server and a container started in CI; tests run the real SSH and container environments. |
| Fuzzing | Ex command parser, pattern validator, key-notation parser, and file decoders (optional CI job). |
| Benchmarks | See [§22](#22-performance). |

All tests are hermetic and deterministic: no real network, API keys, or terminal; time-based
behavior uses paused tokio time.

---

## 24. Project Structure and Dependencies

### 24.1 Source layout

Following `AGENTS.md` §3 (D31):

```text
via/
├── Cargo.toml
├── src/
│   ├── main.rs            # arguments, runtime, terminal; calls into the library
│   ├── lib.rs             # crate root, crate-level Error
│   ├── app/               # event loop, effect dispatch, startup, shutdown
│   ├── core/
│   │   ├── text/          # rope wrapper, coordinates, transactions
│   │   ├── undo/
│   │   ├── marks/
│   │   ├── registers/
│   │   ├── edit/          # modes, grammar, motions, text objects, operators
│   │   ├── keymap/
│   │   ├── ex/            # parser, ranges, commands
│   │   ├── search/        # pattern validation, substitution
│   │   ├── options/
│   │   ├── layout/
│   │   ├── quickfix/
│   │   └── diff/
│   ├── env/               # Environment trait, local, ssh, container
│   ├── files/             # decode, encode, save, recovery
│   ├── syntax/
│   ├── lsp/
│   ├── git/
│   ├── acp/
│   ├── jobs/
│   ├── picker/
│   ├── tree/
│   ├── persist/
│   ├── config/
│   └── ui/                # terminal, input decoding, widgets, themes
├── runtime/
│   ├── queries/           # vendored tree-sitter queries
│   ├── themes/            # built-in themes
│   └── doc/               # :help documentation
├── tests/                 # integration tests
├── benches/
└── designs/
```

If compile times or boundary enforcement become a problem, the modules map directly onto a
Cargo workspace of crates (`via-core`, `via-services`, `via-ui`, `via`); see
[§27](#27-open-questions).

### 24.2 Dependencies

The core stack (`AGENTS.md` §8.3) is approved. Crates marked **proposed** need approval under
`AGENTS.md` §12 when first added. Versions are those current on 2026-12-13.

| Crate | Version | License | Purpose | Status |
|-------|---------|---------|---------|--------|
| `tokio` | 1.x | MIT | Async runtime | Approved |
| `ratatui` | 0.30.x | MIT | Terminal UI | Approved |
| `fancy-regex` | 0.21.x | MIT | Regular expressions | Approved |
| `thiserror` | 2.x | MIT / Apache-2.0 | Error types | Approved |
| `contracts` | 0.6.x | MPL-2.0 | Design by Contract | Approved |
| `ropey` | 1.6.x | MIT | Text rope | Approved (D7) |
| `tree-sitter` | 0.27.x | MIT | Parsing | Approved (D8) |
| grammar crates | various | mostly MIT | Language grammars | Approved (D8) for the languages in [§9.2](#92-tree-sitter-integration); others need approval |
| `openssh` | 0.11.x | MIT / Apache-2.0 | SSH via system OpenSSH | Approved (D12) |
| `openssh-sftp-client` | 0.15.x | MIT | SFTP file operations | Approved (D12) |
| `agent-client-protocol` | 5.x | Apache-2.0 | ACP client | Approved (D14) |
| `serde`, `toml` | 1.x | MIT / Apache-2.0 | Configuration | Approved (D10) |
| `crossterm` (feature `event-stream`) | same as ratatui | MIT | Async terminal input | Proposed |
| `lsp-types` | 0.97.x | MIT | LSP types | Proposed |
| `async-lsp` | 0.2.x | MIT / Apache-2.0 | LSP client main loop | Proposed |
| `imara-diff` | 0.2.x | Apache-2.0 | Diff algorithm | Proposed |
| `nucleo` | 0.5.x | MPL-2.0 | Fuzzy matching | Proposed |
| `ignore` | 0.4.x | Unlicense / MIT | Directory walking, gitignore | Proposed |
| `notify` | 9.x | CC0-1.0 | Local file watching | Proposed |
| `unicode-segmentation` | 1.x | MIT / Apache-2.0 | Grapheme clusters | Proposed |
| `unicode-width` | 0.2.x | MIT / Apache-2.0 | Display widths | Proposed |
| `encoding_rs` | 0.8.x | (Apache-2.0 / MIT) and BSD-3-Clause | Non-UTF-8 encodings | Proposed |
| `arboard` | 3.x | MIT / Apache-2.0 | System clipboard | Proposed |
| `etcetera` | 0.11.x | MIT / Apache-2.0 | XDG base directories | Proposed |
| `serde_json` | 1.x | MIT / Apache-2.0 | State and recovery files | Proposed |
| `clap` | 4.x | MIT / Apache-2.0 | Command-line arguments | Proposed |
| `tracing`, `tracing-appender`, `tracing-subscriber` | 0.1.x / 0.2.x / 0.3.x | MIT | Logging | Proposed |
| `futures` | 0.3.x | MIT / Apache-2.0 | `BoxFuture`, stream utilities | Proposed |
| `tokio-util` | 0.7.x | MIT | Cancellation tokens, codecs | Proposed |
| `slotmap` | 1.x | Zlib | Generational IDs for buffers and windows | Proposed |
| `nix` | latest | MIT | Safe signal handling for suspend | Proposed |
| `tempfile` (dev) | 3.x | MIT / Apache-2.0 | Tests | Proposed |
| `proptest` (dev) | 1.x | MIT / Apache-2.0 | Property tests | Proposed |
| `insta` (dev) | 1.x | Apache-2.0 | Snapshot tests | Proposed |

All licenses listed are compatible with AGPL-3.0. The Claude ACP adapter (Apache-2.0) and the
Antigravity CLI are separate programs that via launches, not linked dependencies.

---

## 25. Roadmap

Each milestone ends with all `AGENTS.md` §15 checks passing and documentation updated.

| Milestone | Deliverables | Exit criteria |
|-----------|--------------|---------------|
| **M0: Foundations** | Library/binary split; event loop; `Environment` trait with the local implementation; terminal lifecycle with `try_init`/`restore`; configuration loading; logging; panic hook; read-only file display. | Opens and scrolls a file; quits cleanly; a forced panic restores the terminal. |
| **M1: Core editing** | Buffer, transactions, undo tree; Normal/Insert/Replace/Visual modes; motions, text objects, operators, counts; registers and clipboard; dot repeat; macros; marks and jump list; loading and saving with encodings and line endings; atomic save; external change detection; recovery files. | Editing test suite and Vim differential tests pass for core commands; byte-exact round-trip tests pass; recovery works after `kill -9`. |
| **M2: Ex commands and layout** | Ex parser and core commands; search, `:s`, `:g`, `:sort` with the Perl-subset validation; options and `:set`; key mappings from configuration; command-line history and completion; windows, splits, tab pages, buffer list; shell commands and filters. | Ex and search test suites pass; documented deviations listed in help. |
| **M3: Presentation and navigation** | tree-sitter highlighting with injections; themes; status line and tab line; file tree sidebar; fuzzy finder; mouse support. | Highlighting meets NFR-1 on large files; picker returns first results in under 50 ms on a 100,000-file repository. |
| **M4: Quickfix and jobs** | Quickfix and location lists, `:grep`, `:make`, error formats, job management. | Built-in error formats parse fixture outputs. |
| **M5: LSP** | Server lifecycle, document sync, diagnostics, completion, hover, navigation, rename, code actions, formatting, symbols. | Works with rust-analyzer, clangd, and gopls in integration tests. |
| **M6: Git and diff mode** | Diff mode; Git status, signs, hunks, blame, index diff. | Diff mode matches Vim on fixture files; Git features work on test repositories. |
| **M7: Remote environments** | SSH environment; devcontainer attach and start; remote LSP, Git, grep. | Full feature set works against an SSH server and a devcontainer in CI. |
| **M8: AI agent pane** | ACP client; pane UI; permissions; buffer-based edits with diff review; terminals; presets for Antigravity and Claude. | End-to-end tests with a fake ACP agent; manual verification with both presets. |
| **M9: Persistence and 1.0** | Persistent undo and state; trust management; help documentation; performance tuning against NFRs; packaging. | All NFR targets met or revised; 1.0 release. |

M5 to M8 depend on M0 to M2 but are largely independent of each other and can be reordered.

---

## 26. Risks

| Risk | Impact | Mitigation |
|------|--------|------------|
| Vim compatibility is large and subtle | Users hit surprising differences | Vim differential tests from M1; documented deviations; prioritize the most-used commands. |
| Searching requires contiguous text (fancy-regex has no rope input) | Memory and latency on very large buffers | Cache one contiguous copy per revision, search in the background, drop caches when idle; revisit if a chunked regex input becomes available. |
| tree-sitter grammar crates lag behind tree-sitter releases | Some languages unavailable | Pin tree-sitter to the version most grammars support; vendor grammars when needed. |
| Agents bypass ACP file access and use their own tools | Agents may read stale disk contents or write files directly | Run agents in the project environment (D24); document that agent-side tools act on disk; review buffer changes; prefer agents that use client file access. |
| Antigravity terms of service for third-party clients | Preset may be disallowed | Confirm terms before shipping the preset; presets are configuration and can be changed without code changes. |
| ACP is evolving | API changes in the SDK | Use stable protocol v1 only; isolate ACP in the `acp` module; pin SDK versions. |
| SSH interactive authentication | Hosts needing passwords or 2FA unusable at first | Key/agent authentication first; askpass support (open question). |
| Remote non-UTF-8 file names | Some remote files cannot be opened | Clear error; revisit with a byte-based remote path type if needed. |
| Clipboard over SSH (OSC 52) not supported by every terminal | Copy to local clipboard fails | Fall back to registers; document supported terminals. |
| `devcontainer` CLI requires Node.js | Starting devcontainers unavailable without it | Attach works without it; clear installation guidance. |
| Single crate grows large | Slow builds, blurred boundaries | Layered module rules; split into a workspace if needed. |

---

## 27. Open Questions

| # | Question | Proposed answer |
|---|----------|-----------------|
| Q1 | How should SSH interactive authentication (passwords, one-time codes, security keys) work? | Implement an `SSH_ASKPASS` helper: via starts `ssh` with `SSH_ASKPASS` pointing to itself in a helper mode, which relays prompts to the running editor over a local socket and shows them in the UI. |
| Q2 | How do agents get credentials on SSH hosts and in containers? | Document that agents must be installed and signed in within that environment; consider forwarding `ANTHROPIC_API_KEY`-style variables only when configured per agent. |
| Q3 | Is the remote naming syntax (`ssh://`, `container://`) acceptable? | Yes as proposed; also accept host aliases from `~/.ssh/config`. |
| Q4 | Should untrusted project configuration be ignored entirely, or should a safe subset (indentation options) apply? | Ignore entirely in 1.0; simpler to reason about. |
| Q5 | Which format for undo files: JSON or a compact binary format? | Start with versioned JSON; switch to a binary format (needs a dependency) if files grow too large. |
| Q6 | Which option defaults should differ from Vim's (D27)? | The table in [§6.7](#67-options); confirm `mouse=nvi` and `undofile` on. |
| Q7 | Is the initial grammar set right? Is runtime grammar loading (requires `unsafe`) wanted later? | As listed in [§9.2](#92-tree-sitter-integration); no runtime loading in 1.x. |
| Q8 | Should agents be allowed to write to disk directly after review is turned off? | No: agent changes always go to buffers; writing remains a user action. |
| Q9 | Single crate or Cargo workspace? | Single crate now (per `AGENTS.md`); revisit at M3. |
| Q10 | Should LSP snippets be expanded with tab stops? | Plain-text insertion in 1.0; snippet navigation in 1.x. |
| Q11 | Should Vim's `:source` run files of ex commands? | Deferred; configuration covers startup needs. |
| Q12 | Is requiring Node.js 22 or newer for the Claude preset acceptable? | Yes: the official Claude ACP adapter is an npm package. A native Anthropic Messages API client was considered and not chosen (D14). |

---

## Appendix A: Default Key Bindings for via Features

Vim's own bindings are unchanged except where noted in [§6.8](#68-documented-deviations-from-vim).
`<Leader>` defaults to `\`.

| Keys | Command | Action |
|------|---------|--------|
| `<Leader>e` | `:Tree toggle` | Toggle the file tree |
| `<Leader>E` | `:Tree reveal` | Show the current file in the tree |
| `<Leader>f` | `:Pick files` | Find files |
| `<Leader>b` | `:Pick buffers` | Switch buffers |
| `<Leader>r` | `:Pick recent` | Recent files |
| `<Leader>/` | `:Pick grep` | Live grep |
| `<Leader>s` | `:Pick symbols` | Symbols |
| `<Leader>:` | `:Pick commands` | Commands |
| `K`, `gd`, `gD`, `grn`, `gra`, `grr`, `gri`, `grt`, `gO`, `]d`, `[d`, `<C-w>d`, `<C-s>` | `:Lsp ...` | See [§11.5](#115-features-and-default-keys) |
| `]h`, `[h` | | Next / previous Git hunk |
| `<Leader>hp` | `:Git hunk preview` | Preview hunk |
| `<Leader>hr` | `:Git hunk reset` | Reset hunk to the index |
| `<Leader>hb` | `:Git blame` | Blame the current line |
| `<Leader>hd` | `:Git diff` | Diff against the index |
| `<Leader>aa` | `:Agent toggle` | Toggle the agent pane |
| `<Leader>an` | `:Agent new` | New agent session |
| `<Leader>ac` | `:Agent add` | Add buffer or selection as context |
| `gr` (in the agent transcript) | `:Agent review` | Review the changes of the turn under the cursor |
| | `:Remote ssh {host}` | Open a tab on an SSH host |
| | `:Container up`, `:Container attach` | Start or attach to a devcontainer |
| | `:Lsp info`, `:Lsp restart` | Language server status and control |
| | `:Trust`, `:Trust revoke` | Trust or distrust the project configuration |

## Appendix B: Example Configuration

```toml
# ~/.config/via/config.toml
leader = " "

[editor]
number = true
relativenumber = true
expandtab = true
shiftwidth = 4
tabstop = 4
ignorecase = true
smartcase = true
scrolloff = 8
clipboard = "unnamedplus"

[keymap.normal]
"<C-p>" = { action = "picker.files" }
"<Leader>w" = ":w<CR>"
"Y" = "y$"

[keymap.insert]
"jk" = "<Esc>"

[theme]
name = "dark"
[theme.overrides]
Comment = { fg = "#7f8c98", italic = true }

[languages.rust]
language_servers = ["rust-analyzer"]
formatter = { command = "rustfmt", args = ["--edition", "2024"] }
format_on_save = true

[languages.python]
shiftwidth = 4
language_servers = ["basedpyright"]

[language_servers.rust-analyzer]
command = "rust-analyzer"
[language_servers.rust-analyzer.settings]
check = { command = "clippy" }

[agents.antigravity]
command = "agy"
args = ["acp"]

[agents.claude]
command = "claude-agent-acp"
review = "always"          # or "auto-accept" (changes still go to buffers)
confirm_commands = true

[grep]
program = "rg --vimgrep --smart-case"

[make]
program = "cargo build --message-format=short"
error_formats = ["rustc"]

[[make.custom_formats]]
name = "mytool"
pattern = '^(?<file>[^:]+):(?<line>\d+): (?<type>error|warning): (?<message>.*)$'

[container]
engine = "podman"

[remote]
idle_disconnect_minutes = 30
```

## Appendix C: References

- Vim documentation (`:help`), the specification for Vim-compatible behavior:
  <https://vimhelp.org/>
- Agent Client Protocol: <https://agentclientprotocol.com/>
- ACP Rust SDK: <https://github.com/agentclientprotocol/rust-sdk>
- Antigravity CLI ACP server: <https://antigravity.google/docs/cli/acp.md>
- Claude ACP adapter: <https://www.npmjs.com/package/@agentclientprotocol/claude-agent-acp>
- Language Server Protocol 3.17:
  <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/>
- Development Containers specification and CLI: <https://containers.dev/>
- tree-sitter: <https://tree-sitter.github.io/tree-sitter/>
- ropey: <https://docs.rs/ropey>
- fancy-regex syntax: <https://docs.rs/fancy-regex>
- openssh crate: <https://docs.rs/openssh>
- ratatui: <https://ratatui.rs/>
