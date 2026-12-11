# OpenBeans User Guide

This guide covers day-to-day workflows, how OpenBeans keeps your plain-text `.beancount` files safe, supported bank statement formats, and power-user tips.

---

## 1. Plain-Text Files Are Always the Source of Truth

OpenBeans never asks you to migrate away from plain-text `.beancount` files or Git:

- **Derived index cache:** On first open, OpenBeans parses your root `.beancount` file (following all relative and glob `include` directives), books transactions, and writes a disposable SQLite WAL + FTS5 cache under `~/.cache/openbeans/` keyed by the SHA-256 manifest of your source files.
  Decimal amounts retain up to 18 fractional digits. Longer input numbers and posting weights from units times price or cost are rounded to 18 digits, with ties rounded to even.
- **Sub-millisecond reopens:** If no source file has changed, reopening skips parsing and indexing completely (~0.67 ms on 25,333 entries).
- **Live hot-reload:** Edit any included `.beancount` file in Vim, VS Code, or Emacs and save. OpenBeans detects the change on a background thread and applies an incremental SQLite update (~31 ms for small edits) without losing your active filters or scroll position.
- **Manual rebuild:** Click **Rebuild Cache** in **Ledger & Stats (`6`)** at any time to discard and regenerate the SQLite cache cleanly.

---

## 2. Opening Ledgers & Navigating Fast

- **CLI:** `openbeans-desktop /path/to/main.beancount` (or `--file /path/to/main.beancount`).
- **In-app:** Press `Ctrl+O` (`Cmd+O` on macOS) or drag and drop a `.beancount` / `.bean` file onto the window.
- **Global Time Window:** The top bar switches between `YTD | 1Y | 3Y | 5Y | 10Y | All`. Changing the window narrows what is listed without altering full-history opening balances or price history.
- **Conversion Mode:** Switch the top-bar conversion pill between `Market USD` (click to cycle `USD` / `EUR` / `GBP` / `CAD`), `At Cost` (acquisition cost basis), and `Units` (native commodity units without FX conversion).
- **All-History Omnibox (`Ctrl+K` / `Cmd+K`):** Always searches across the entire ledger regardless of the active time window. Supports text (`Trader`), exact amounts (`64.80`), comparisons (`>500`), ranges (`100..500`), accounts, payees, tags, saved queries, and workspace commands.
- **Saved Views:** Pin your current Journal filters using **`+ Pin view`** so one-click filters live permanently in the left sidebar.

### Browser server

Build just the headless binary with `cargo build --release -p openbeans-cli`. Use `./target/release/openbeans serve --demo` or `./target/release/openbeans serve ./main.beancount`, then open <http://127.0.0.1:8787/>. `--file` is equivalent to the positional path. The desktop binary also accepts `serve`. Both serve the same responsive UI with the eight workspaces and Espresso Dark / Archival Paper Light themes.

- **Network access:** Loopback is the default. A LAN bind such as `--bind 0.0.0.0:8787 --token YOUR_SECRET` requires a token unless you explicitly pass `--allow-unauthenticated`. That override makes all data, including attachments, available to anyone who can reach the server.
- **Credentials:** Pass `--token-file PATH`, set `OPENBEANS_TOKEN`, or use `--generate-token` to print a random token once on startup. Sign in with the token in your browser; API clients send `Authorization: Bearer <token>`. Keep the printed token or token file private.
- **HTTPS:** Put a reverse proxy on the same host using the [Caddy example](../README.md#4-serve-the-same-ledger-in-a-browser). Preserve the browser's `Host` and have the proxy set `X-Forwarded-Proto`. For a subpath such as `/books/`, pass `--base-path /books` and forward the prefix unchanged. No overlay network is required.
- **Read-only:** `--read-only` keeps browsing, attachments, queries, and CSV export available, but disables Quick-Add, approvals, import, and manual cache rebuild. The watcher still indexes external edits. Use `--no-watch` to stop polling the files; successful browser edits still refresh the index.
- **Bounded data:** Journal and report APIs accept `limit` and `offset` where paginated. BQL's **Export CSV page** downloads the displayed result page. Amounts are exact strings, and source and attachment paths shown in the browser do not expose machine-local home directories.

---

## 3. Safe In-App Editing (`Ctrl+N`, Triage, Import)

Every write operation in OpenBeans goes through [`openbeans_core::writer`](../crates/openbeans-core/src/writer.rs):

1. Formats clean, balanced Beancount syntax and verifies it with the parser and booker.
2. Shows you a live unified diff before touching disk.
3. Re-reads the target file and verifies its SHA-256 digest right before commit. If the file changed in your external editor while the dialog was open, OpenBeans refuses to overwrite it and reports a conflict.
4. Writes to a temporary sibling file in the same directory, calls `sync_all()`, and atomically renames it into place.

### Quick-Add (`Ctrl+N`)
- Autocompletes payees and accounts from your ledger.
- Automatically suggests the most common counter-account for a payee based on your history.
- Leaves one posting blank (`Auto`) to interpolate the balancing leg automatically.

### Flagged `!` Review Queue (`7`)
- Lists all pending (`!`) transactions newest first.
- Press `j` / `k` (or `Up` / `Down`) to step through items.
- Edit the narration or posting accounts inline if needed, inspect the live diff, and press `a` (or **Approve & Next**) to patch `!` -> `*` while preserving every surrounding comment and line break.

---

## 4. Importing Bank & Card Statements (`8`)

Drop a statement file directly onto the window (or click **Open Statement File** in Workspace `8`). Supported formats:

| Format | Extensions | Notes |
|---|---|---|
| **ISO 20022 `camt.053`** | `.xml` | Exact decimal amounts, booking/value dates, bank references, and automatic `OPBD`/`CLBD` opening-to-closing balance verification. |
| **SWIFT MT940** | `.mt940`, `.sta`, `.mt` | Parses `:60F:`, `:61:`, `:86:`, `:62F:` with opening-to-closing balance tie-out. |
| **Bank & Card CSVs** | `.csv` | Built-in detection for Chase, Amex, Fidelity, Vanguard, Revolut, IBKR, plus a Generic CSV detector handling US (`1,234.56`), European (`1.234,56`), and apostrophe (`1'234.56`) decimals. |

OpenBeans automatically:
- Flags likely duplicates (`Duplicate?`) and pre-unchecks them (while preserving legitimate same-day identical purchases via 1-to-1 matching).
- Flags likely internal transfers (`Transfer`).
- Suggests counter-accounts using built-in rules plus your own ledger's payee history.
- Lets you review and edit every row and inspect the complete batch diff before appending.

---

## 5. Receipts & PDF Attachments

Link receipts using either standard Beancount `document` directives or transaction/posting metadata keys (`document`, `filename`, `receipt`, `attachment`, `proof`):

```beancount
2026-03-14 * "Trader Joe's" "Weekly groceries"
  receipt: "receipts/2026-03-14-trader-joes.png"
  Expenses:Food:Groceries  64.80 USD
  Assets:US:Chase:Checking
```

OpenBeans resolves paths strictly inside your ledger root directory (blocking `../` or symlink escapes), renders PNG/JPG/WebP thumbnails inline in the Inspector, and renders first-page PDF previews when `pdftoppm` is installed.

---

## 6. Supported Beancount Features & Known Boundaries

- **Supported natively:** All 12 directive types (`transaction`, `open`, `close`, `balance`, `pad`, `price`, `note`, `document`, `event`, `query`, `custom`, `commodity`), `include` (relative paths + sorted globs + cycle detection), `option` (including `operating_currency`, `booking_method`, and custom account root names like `name_assets`), `pushtag`/`poptag`, `pushmeta`/`popmeta`, costs `{...}`/`{{...}}`, prices `@`/`@@`, arithmetic expressions in posting amounts, `STRICT`/`FIFO`/`LIFO` lot booking, parent-subtree `balance` assertions and `pad`, and a fast native BQL subset.
- **Explicit warnings:** If your ledger declares Python `plugin` directives or unsupported syntax, OpenBeans surfaces a visible warning banner in the UI rather than silently dropping entries or executing untrusted code. Malformed transactions are rejected atomically during booking so balances are never mis-interpolated.
