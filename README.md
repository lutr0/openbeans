# OpenBeans

**A fast native desktop app and headless browser server for [Beancount](https://beancount.github.io/) ledgers, built in Rust.**

Your `.beancount` files and Git history stay canonical. OpenBeans indexes them into a local SQLite WAL + FTS5 cache for fast browsing, search, and reports in the native app or on a desktop or mobile browser.

![OpenBeans Overview](docs/screenshots/overview-dark.png)

---

## Why OpenBeans?

- **Instant on large ledgers:** Reopens a 25,333-entry (24,087-transaction) multi-file ledger from disk cache in **0.67 ms**, searches all history in **68 us**, and virtual-scrolls every transaction at native GPU speed.
- **Plain-text files stay canonical:** OpenBeans never locks your data in a proprietary database. Your `.beancount` files stay plain text in Git, a background watcher hot-reloads edits incrementally in **~31 ms**, and every in-app edit verifies the file's SHA-256 hash before writing.
- **Zero Python required to start:** Includes a pure-Rust multi-file Beancount parser, exact `i128` decimal double-entry booker (`STRICT`, `FIFO`, `LIFO`), balance assertion checker, and built-in BQL query engine.
- **Detailed when you need it, effortless to browse:** Smart active time windows (`YTD | 1Y | 3Y | 5Y | 10Y | All`), top-bar conversion switching (`Market USD/EUR/GBP/CAD | At Cost | Units`), `Ctrl+K` all-history search, click-to-drill-down charts, and a live `.beancount` source inspector.

---

## Quick Start

### Install & Update

Install the headless CLI on Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/lutr0/openbeans/main/install.sh | sh
```

To also install the desktop app where a prebuilt archive is available:

```sh
curl -fsSL https://raw.githubusercontent.com/lutr0/openbeans/main/install.sh | sh -s -- --desktop
```

Run `openbeans update` to install a newer stable release, or `openbeans update --check` to check without installing. For the desktop app, use `openbeans-desktop update`. See the [installation and update guide](docs/GUIDE.md#install--update) for Windows downloads, supported platforms, and more options.

**Build from source** with the Rust toolchain selected by [`rust-toolchain.toml`](rust-toolchain.toml). Use this for Linux ARM64, where prebuilt archives are not published, or any platform missing the binary you need:

```sh
git clone https://github.com/lutr0/openbeans.git
cd openbeans
cargo run --release -p openbeans-desktop
# Or try the headless browser server:
cargo run --release -p openbeans-cli -- serve --demo
```

Optional: install `pdftoppm` (`poppler-utils`) for inline PDF receipt previews in the Inspector.

### 1. Try the built-in 25,333-entry demo ledger

Run the desktop app with no arguments to try a realistic 12-year, 17-file US/USD household demo ledger (24,087 transactions, 311 accounts, 375 balance assertions, 313 custom/budget directives, 138 prices, 95 notes, 8 saved BQL queries):

```bash
openbeans-desktop
```

### 2. Open your own `.beancount` ledger

Pass your root `.beancount` file directly on the command line (multi-file `include` trees and globs are followed automatically):

```bash
openbeans-desktop /path/to/main.beancount
# or
openbeans-desktop --file /path/to/main.beancount
```

You can also open any `.beancount` or `.bean` file while running with **`Ctrl+O`** (`Cmd+O` on macOS) or by **dragging and dropping** it onto the window.

### 3. Run the built-in benchmark

```bash
openbeans-desktop --bench
```

### 4. Serve the same ledger in a browser

```bash
openbeans serve --demo
openbeans serve ./main.beancount --read-only
```

Open <http://127.0.0.1:8787/>. The CLI needs no GPU, display server, Node.js, or private network service. `openbeans-desktop serve`, for users who already have the desktop binary, accepts the same options. Use `openbeans bench [LEDGER]` for the headless benchmark.

For a trusted LAN, use `openbeans serve ./main.beancount --bind 0.0.0.0:8787 --token YOUR_SECRET`, or use `--generate-token` to print a fresh random token at startup. Plain HTTP does not encrypt the token or ledger. For other networks, keep the server on loopback with a token and terminate HTTPS at a reverse proxy. Example Caddyfile:

```caddyfile
books.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

See the [browser server guide](docs/GUIDE.md#browser-server) for token files, proxy subpaths, and read-only behavior.

---

## Visual Tour

### Overview: Trends, Cashflow Sankey & Expense Treemap (`1`)

Switch between **Trends** (Net Worth curve + click-to-drill-down Monthly Income vs. Expenses), **Cashflow Sankey** (income sources flowing into spending categories and net savings), and a squarified **Hierarchical Expense Treemap**. Click any bar, ribbon, or tile to open its matching transactions in the Journal.

| Cashflow Sankey | Hierarchical Expense Treemap |
|---|---|
| ![Cashflow Sankey](docs/screenshots/overview-sankey.png) | ![Expense Treemap](docs/screenshots/overview-treemap.png) |

### Virtualized Journal, Running Balances & Live Source Inspector (`2`)

Scroll through 24,000+ transactions smoothly using native GPU virtualization (`El::virtual_rows`). Filter by text (`/`), exact amounts or ranges (`42.50`, `>500`, `100..500`), commodity, flag (`*` / `!`), or pinned **Saved Views** in the sidebar.

- Click an **Account** or **Counter-account** cell to jump straight to that account's Journal. Click elsewhere on a transaction row to open the **Source Inspector (`Ctrl+E`)** with its postings, lots, prices, source lines, and attachments.
- Filtering to a specific account reveals a collapsible **Account Mini-Dashboard** (opening/closing balance, sparkline, monthly inflow/outflow bars), a **Running Balance** column, and inline **`PASS`/`FAIL` Balance Assertion** checkpoints.

| Journal + Live `.beancount` Inspector | Account Running Balance & Balance Assertions |
|---|---|
| ![Journal and Source Inspector](docs/screenshots/journal-inspector.png) | ![Account Running Balance](docs/screenshots/journal-account.png) |

### Chart of Accounts & Multi-Year Comparison (`3`)

Built for large charts of accounts (300+ `open` directives): switch between **Balance Sheet**, **Income Statement**, and **Trial Balance**, hide inactive accounts with one click, and toggle **Multi-Year Comparison** (`2023 | 2024 | 2025 | 2026 | YoY`). Click any account's year-over-year variance to see the **Top Driver Payees** behind the change.

![Multi-Year Comparison in Archival Paper Light](docs/screenshots/accounts-multiyear-light.png)

### Safe Editing, `!` Triage Queue & Bank Statement Import (`Ctrl+N`, `7`, `8`)

All edits preserve your plain-text `.beancount` workflow. Before writing, OpenBeans previews the exact unified diff, verifies the target file's SHA-256 hash so external editor changes are never overwritten, validates the result with the parser, and writes atomically.

- **Quick-Add Modal (`Ctrl+N`):** Payee and account autocomplete, automatic counter-account suggestions learned from your ledger history, live balance/interpolation validation, and instant diff preview.
- **Triage Queue (`7`):** Step through flagged (`!`) transactions with `j`/`k`, edit narrations or accounts inline, and press `a` to patch `!` -> `*` byte-for-byte.
- **Bank & Card Import Studio (`8`):** Drop or open **ISO 20022 `camt.053` XML**, **SWIFT MT940**, or **CSV** statements (Chase, Amex, Fidelity, Vanguard, Revolut, IBKR, and generic CSV). Checks opening/closing balances, detects likely duplicates and inter-account transfers, suggests categories, and appends selected entries as a single reviewed batch.

| Quick-Add Modal (`Ctrl+N`) | Flagged `!` Review Queue (`7`) |
|---|---|
| ![Quick-Add Modal](docs/screenshots/quick-add.png) | ![Triage Queue](docs/screenshots/triage.png) |

![Bank Statement Import Studio](docs/screenshots/import-light.png)

### Holdings (`4`), Saved BQL Queries (`5`), Ledger Stats (`6`) & All-History Omnibox (`Ctrl+K`)

- **Holdings (`4`):** Track cost lots, unit costs, latest dated prices, unrealized P&L, and explicit missing-price counts.
- **Queries (`5`):** Runs saved `query` directives straight from your `.beancount` files using the built-in BQL engine, with exact CSV export.
- **Omnibox (`Ctrl+K`):** Searches across **all history** (ignoring the active time window) by payee, narration, account, tag, or exact amount in under 1 ms.

| Holdings & Cost Lots (`4`) | All-History Omnibox (`Ctrl+K`) |
|---|---|
| ![Holdings and Prices](docs/screenshots/holdings-dark.png) | ![Financial Omnibox](docs/screenshots/palette.png) |

---

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `1` to `8` | Switch workspaces (`Overview`, `Journal`, `Accounts`, `Holdings`, `Queries`, `Ledger & Stats`, `Triage`, `Import`) |
| `Ctrl+K` / `Cmd+K` | Open all-history Financial Omnibox |
| `Ctrl+N` / `Cmd+N` | Open Quick-Add Transaction modal |
| `Ctrl+O` / `Cmd+O` | Open a `.beancount` file |
| `Ctrl+E` / `Cmd+E` | Toggle right-hand Transaction & Source Inspector |
| `Ctrl+T` / `Cmd+T` | Toggle Espresso Dark / Archival Paper Light theme |
| `/` | Focus inline Journal search |
| `j` / `k` or `Up` / `Down` | Move selection in Journal, Triage, and Omnibox |
| `a` | Approve flagged (`!`) transaction in Triage |
| `Enter` / `Esc` | Open/confirm or dismiss modal/inspector |

---

## Performance Benchmarks

Measured with `cargo run --release -p openbeans-desktop -- --bench` on the 25,333-entry (24,087-transaction, 17-file) demo ledger with a file-backed SQLite WAL index (31-sample warm medians):

| Operation | Measured Time |
|---|---:|
| Cold parse + book + cached index build | 453.1 ms |
| **Warm cached reopen (unchanged files)** | **0.67 ms** (672 us) |
| **Incremental save (1-transaction edit)** | **31.3 ms** |
| Warm journal page (50 rows) | **0.036 ms** (36 us) |
| Warm virtual row page (64 IDs) | **0.113 ms** (113 us) |
| Warm all-history omnibox search (20 hits) | **0.068 ms** (68 us) |
| Warm cashflow Sankey (YTD) | **0.409 ms** (409 us) |
| Warm expense treemap (YTD) | **0.643 ms** (643 us) |
| Warm account running balance + checkpoints | **2.47 ms** |
| Warm full account tree (311 accounts) | **4.33 ms** |
| Warm multi-year comparison (4 years) | **8.97 ms** |

---

## Architecture

OpenBeans is a six-crate Rust workspace (`#![forbid(unsafe_code)]`):

```text
openbeans/
├── crates/openbeans-core   # Exact i128 Decimal, multi-file Beancount parser & booker,
│                           # native BQL runner, SHA-256 safe writer, bank importer, attachments
├── crates/openbeans-store  # Disposable SQLite WAL + FTS5 index, persistent disk cache,
│                           # atomic incremental updates, rollups, running balances, multi-year queries
├── crates/openbeans-serve  # Headless HTTP, token and session auth, bounded JSON API, embedded web app
├── crates/openbeans-update # Release checks and verified binary updates
├── apps/openbeans-cli      # Headless openbeans serve, bench, and update commands
└── apps/openbeans-desktop  # Rune native GPU desktop app and optional serve command
```

For deeper details on workflows, safe editing guarantees, bank CSV/XML formats, and headless snapshot testing, see the **[User Guide](docs/GUIDE.md)**.

---

## Development & Testing

```bash
# Run the full test suite
cargo test --workspace

# Run strict lints
cargo clippy --workspace --all-targets -- -D warnings

# Capture a headless 1440x900 GPU screenshot of any scene
cargo run --release -p openbeans-desktop -- --scene overview --theme dark --size 1440x900 --snap /tmp/overview.png
```

---

## License

[MIT](LICENSE)
