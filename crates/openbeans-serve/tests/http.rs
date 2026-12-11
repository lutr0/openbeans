use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use openbeans_serve::{ServeConfig, Server};
use serde_json::{Value, json};

const LEDGER: &str = r#"option "operating_currency" "USD"
2024-01-01 open Assets:Checking USD
2024-01-01 open Assets:Brokerage ACME
2024-01-01 open Income:Salary USD
2024-01-01 open Expenses:Groceries USD
2024-01-01 query "Purchases" "SELECT payee, narration WHERE account ~ 'Expenses'"
2025-04-02 note Assets:Checking "Statement reviewed"
2026-01-01 * "Employer" "Paycheck"
  Assets:Checking 99.00 USD
  Income:Salary -99.00 USD
2026-01-02 * "Trader Harbor" "Weekly supplies" #weekly
  receipt: "receipt.png"
  proof: "../outside.png"
  attachment: "missing.pdf"
  Expenses:Groceries 10.25 USD
  Assets:Checking -10.25 USD
2026-01-03 ! "Pending Grocery" "Needs review"
  Expenses:Groceries 2.50 USD
  Assets:Checking -2.50 USD
2026-01-04 balance Assets:Checking 86.25 USD
2026-01-05 * "Broker" "Buy shares"
  Assets:Brokerage 2 ACME {5.00 USD}
  Assets:Checking -10.00 USD
2026-01-05 price ACME 6.50 USD
2026-01-06 custom "budget" "Expenses:Groceries" 50.00 USD
"#;

const STATEMENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.04">
<BkToCstmrStmt><Stmt>
<Acct><Id><Othr><Id>0000001234</Id></Othr></Id><Ccy>USD</Ccy></Acct>
<Bal><Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp><Amt Ccy="USD">76.25</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-02-01</Dt></Dt></Bal>
<Bal><Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp><Amt Ccy="USD">69.25</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-02-28</Dt></Dt></Bal>
<Ntry><Amt Ccy="USD">7.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><BookgDt><Dt>2026-02-14</Dt></BookgDt>
<NtryDtls><TxDtls><Refs><AcctSvcrRef>OPENBEANS-SAMPLE-1</AcctSvcrRef></Refs><Amt Ccy="USD">4.00</Amt>
<RltdPties><Cdtr><Nm>Harbor Bookshop</Nm></Cdtr></RltdPties><RmtInf><Ustrd>Book purchase</Ustrd></RmtInf></TxDtls>
<TxDtls><Refs><AcctSvcrRef>OPENBEANS-SAMPLE-2</AcctSvcrRef></Refs><Amt Ccy="USD">3.00</Amt>
<RltdPties><Cdtr><Nm>Central Market</Nm></Cdtr></RltdPties><RmtInf><Ustrd>Produce purchase</Ustrd></RmtInf></TxDtls></NtryDtls>
</Ntry></Stmt></BkToCstmrStmt></Document>"#;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg==";
const EXTERNAL_TXN: &str = r#"
2026-04-01 * "Outside Editor" "Watcher update"
  Expenses:Groceries 4.25 USD
  Assets:Checking -4.25 USD
2026-04-02 balance Assets:Checking 0.00 USD
"#;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    activity: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let books = dir.path().join("books");
        fs::create_dir(&books).unwrap();
        let root = books.join("main.beancount");
        let activity = books.join("activity.bean");
        fs::write(&root, "include \"activity.bean\"\n").unwrap();
        fs::write(&activity, LEDGER).unwrap();
        fs::write(books.join("receipt.png"), STANDARD.decode(PNG).unwrap()).unwrap();
        fs::write(dir.path().join("outside.png"), b"not for serving").unwrap();
        Self {
            _dir: dir,
            root,
            activity,
        }
    }

    fn config(&self) -> ServeConfig {
        ServeConfig {
            ledger: self.root.clone(),
            bind: "127.0.0.1:0".to_owned(),
            ..ServeConfig::default()
        }
    }

    fn append(&self, text: &str) {
        OpenOptions::new()
            .append(true)
            .open(&self.activity)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
}

struct Response {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Response {
    fn check(&self, expected: u16) {
        assert_eq!(
            self.status,
            expected,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(self.headers["x-content-type-options"], "nosniff");
        assert_eq!(self.headers["x-frame-options"], "DENY");
        assert_eq!(self.headers["referrer-policy"], "no-referrer");
        assert_eq!(self.headers["cache-control"], "no-store");
        assert!(self.headers["content-security-policy"].contains("script-src 'self'"));
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn ok(self) -> Value {
        self.check(200);
        self.json()
    }
}

fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Response {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "{method} {path} HTTP/1.0\r\nConnection: close\r\n").unwrap();
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("Host"))
    {
        write!(stream, "Host: {addr}\r\n").unwrap();
    }
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
    {
        write!(stream, "Content-Length: {}\r\n", body.len()).unwrap();
    }
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n").unwrap();
    }
    stream.write_all(b"\r\n").unwrap();
    stream.write_all(body).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let split = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    let mut lines = std::str::from_utf8(&bytes[..split]).unwrap().lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|line| {
            let (name, value) = line.split_once(':').unwrap();
            (name.to_ascii_lowercase(), value.trim().to_owned())
        })
        .collect();
    Response {
        status,
        headers,
        body: bytes.split_off(split + 4),
    }
}

fn get(server: &Server, path: &str) -> Response {
    request(server.addr(), "GET", path, &[], &[])
}

fn post(server: &Server, path: &str, body: Value) -> Response {
    request(
        server.addr(),
        "POST",
        path,
        &[("Content-Type", "application/json")],
        &serde_json::to_vec(&body).unwrap(),
    )
}

#[test]
fn network_gate_and_subpath() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.bind = "0.0.0.0:0".to_owned();
    let error = Server::start(config.clone()).err().expect("network gate");
    assert!(
        error
            .to_string()
            .contains("Refusing to bind non-loopback address without authentication")
    );
    config.token = Some("".to_owned());
    assert!(
        Server::start(config.clone()).is_err(),
        "empty token must not unlock a public bind"
    );
    config.token = Some(openbeans_serve::generate_token().unwrap());
    Server::start(config).unwrap().shutdown().unwrap();

    let mut config = fixture.config();
    config.base_path = "/books/".to_owned();
    let server = Server::start(config).unwrap();
    let redirect = get(&server, "/books");
    redirect.check(308);
    assert_eq!(redirect.headers["location"], "/books/");
    let shell = get(&server, "/books/");
    shell.check(200);
    assert!(String::from_utf8(shell.body).unwrap().contains("OpenBeans"));
    get(&server, "/books/styles.css").check(200);
    get(&server, "/books/app.js").check(200);
    get(&server, "/books-sibling/api/health").check(404);
    get(&server, "/api/health").check(404);
    get(&server, "/books/api/health").check(200);
    request(
        server.addr(),
        "GET",
        "/books/api/health",
        &[("Host", "outside.example")],
        &[],
    )
    .check(403);
}

#[test]
fn token_cookie_origin_read_only_and_body_limits() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.token = Some("fixture-token".to_owned());
    config.read_only = true;
    let server = Server::start(config).unwrap();
    let addr = server.addr();
    get(&server, "/").check(200);
    let denied = get(&server, "/api/health");
    denied.check(401);
    assert!(denied.headers["www-authenticate"].starts_with("Bearer"));
    assert_eq!(
        get(&server, "/api/auth/status").ok(),
        json!({"authenticated":false,"auth_required":true,"read_only":true})
    );
    let bearer = ("Authorization", "Bearer fixture-token");
    let health = request(addr, "GET", "/api/health", &[bearer], &[]).ok();
    assert_eq!(health["read_only"], true);
    post(&server, "/api/auth/login", json!({"token":"wrong"})).check(401);
    let login = br#"{"token":"fixture-token"}"#;
    let json_type = ("Content-Type", "application/json");
    request(
        addr,
        "POST",
        "/api/auth/login",
        &[json_type, ("Origin", "https://outside.example")],
        login,
    )
    .check(403);
    request(addr, "POST", "/api/auth/login", &[], login).check(415);
    let origin = format!("http://{addr}");
    let session = request(
        addr,
        "POST",
        "/api/auth/login",
        &[json_type, ("Origin", &origin)],
        login,
    );
    session.check(200);
    let cookie_header = &session.headers["set-cookie"];
    for attr in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie_header.contains(attr));
    }
    let cookie = ("Cookie", cookie_header.split(';').next().unwrap());
    request(addr, "GET", "/api/health", &[cookie], &[]).check(200);
    let logout = request(addr, "POST", "/api/auth/logout", &[cookie], &[]);
    logout.check(200);
    assert!(logout.headers["set-cookie"].contains("Max-Age=0"));
    request(addr, "GET", "/api/health", &[cookie], &[]).check(401);
    let proxied = request(
        addr,
        "POST",
        "/api/auth/login",
        &[
            json_type,
            ("Host", "books.example.com"),
            ("X-Forwarded-Proto", "https"),
            ("Origin", "https://books.example.com"),
        ],
        login,
    );
    proxied.check(200);
    assert!(proxied.headers["set-cookie"].ends_with("; Secure"));

    for route in [
        "quick-add/commit",
        "triage/commit",
        "import/commit",
        "cache/rebuild",
        "quick-add/preview",
        "import/parse",
    ] {
        request(
            addr,
            "POST",
            &format!("/api/{route}"),
            &[bearer, json_type],
            b"{}",
        )
        .check(403);
    }
    request(
        addr,
        "POST",
        "/api/queries/run",
        &[bearer, json_type],
        br#"{"query":"SELECT payee LIMIT 1"}"#,
    )
    .check(200);
    request(
        addr,
        "POST",
        "/api/queries/run",
        &[
            bearer,
            json_type,
            ("Content-Length", "262145"),
            ("Expect", "100-continue"),
        ],
        &[],
    )
    .check(413);
}

#[test]
fn exact_paginated_reports_and_safe_attachments() {
    let fixture = Fixture::new();
    let server = Server::start(fixture.config()).unwrap();
    let health = get(&server, "/api/health").ok();
    assert_eq!(health["currency"], "USD");
    assert_eq!(health["counts"]["transaction"], 4);
    assert_eq!(health["flagged_count"], 1);
    let first = get(&server, "/api/journal?limit=2").ok();
    let second = get(&server, "/api/journal?limit=2&offset=2").ok();
    assert_eq!(first["total_count"], 4);
    assert_eq!(first["rows"].as_array().unwrap().len(), 2);
    assert_eq!(second["rows"].as_array().unwrap().len(), 2);
    assert_ne!(first["rows"][0]["id"], second["rows"][0]["id"]);
    assert!(
        get(&server, "/api/journal?limit=2&offset=4").ok()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    get(&server, "/api/journal?limit=0").check(400);
    get(&server, "/api/journal?from=2026-03-01&to=2026-01-01").check(400);
    let filtered = get(
        &server,
        "/api/journal?q=Trader&amount=10.25&account=Expenses&commodity=USD&flag=%2A",
    )
    .ok();
    assert_eq!(filtered["total_count"], 1);
    let account = get(
        &server,
        "/api/journal/account?account=Assets%3AChecking&limit=2&offset=2",
    )
    .ok();
    assert_eq!(account["total_items"], 5);
    assert_eq!(
        account["items"][0]["running_balance"]["units"]["USD"],
        "86.25"
    );
    assert_eq!(account["items"][1]["status"], "PASS");
    assert_eq!(account["items"][1]["actual"], "86.25");
    assert_eq!(
        account["summary"]["closing_balance"]["units"]["USD"],
        "76.25"
    );
    assert_eq!(
        get(&server, "/api/omnibox?q=Trader&limit=2").ok()["transactions"][0]["payee"],
        "Trader Harbor"
    );
    assert_eq!(
        get(&server, "/api/omnibox?q=10.25").ok()["transactions"][0]["payee"],
        "Trader Harbor"
    );
    assert_eq!(get(&server, "/api/sankey").ok()["total_expenses"], "12.75");
    assert_eq!(get(&server, "/api/treemap").ok()["value"], "12.75");
    let overview = get(&server, "/api/overview?mode=market&ccy=USD").ok();
    assert_eq!(overview["kpis"]["income"], "99");
    assert_eq!(overview["kpis"]["expenses"], "12.75");
    assert_eq!(overview["kpis"]["savings_rate"], "0.87121212");
    for path in [
        "/api/overview?mode=cost",
        "/api/overview?mode=units",
        "/api/accounts?tab=bs&hide_inactive=true",
    ] {
        get(&server, path).check(200);
    }
    let multiyear = get(&server, "/api/accounts/multiyear?tab=is&limit=1").ok();
    assert_eq!(multiyear["years"], json!([2023, 2024, 2025, 2026]));
    assert_eq!(multiyear["rows"].as_array().unwrap().len(), 1);
    let holdings = get(&server, "/api/holdings?commodity=ACME").ok();
    assert_eq!(holdings["lots"][0]["units"], "2");
    assert_eq!(holdings["price_history"][0]["price"], "6.5");
    let ledger = get(&server, "/api/ledger").ok();
    assert_eq!(ledger["notes"].as_array().unwrap().len(), 1);
    assert!(
        ledger["manifest"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["file"] == "activity.bean")
    );
    assert_eq!(
        get(&server, "/api/queries").ok()["queries"][0]["name"],
        "Purchases"
    );
    let query = json!({"query":"SELECT payee WHERE account ~ 'Expenses' ORDER BY payee"});
    let result = post(&server, "/api/queries/run?limit=1", query.clone()).ok();
    assert_eq!(result["total_count"], 2);
    assert_eq!(result["rows"].as_array().unwrap().len(), 1);
    let csv = post(&server, "/api/queries/run?format=csv", query);
    csv.check(200);
    assert!(csv.headers["content-type"].starts_with("text/csv"));
    assert!(
        String::from_utf8(csv.body)
            .unwrap()
            .contains("Trader Harbor")
    );

    let id = &filtered["rows"][0]["id"];
    let id = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
    let detail = get(&server, &format!("/api/txn/{id}")).ok();
    assert_eq!(detail["source"]["file"], "activity.bean");
    assert!(
        detail["source"]["raw_text"]
            .as_str()
            .unwrap()
            .contains("Weekly supplies")
    );
    assert_eq!(detail["postings"][0]["units"]["number"], "10.25");
    for (status, expected) in [
        ("Found", 200),
        ("Missing", 404),
        ("BlockedOutsideRoot", 403),
    ] {
        let item = detail["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["status"] == status)
            .unwrap();
        let bytes = get(&server, &format!("/api/attachments/{id}/{}", item["idx"]));
        bytes.check(expected);
        if expected == 200 {
            assert_eq!(bytes.headers["content-type"], "image/png");
            assert_eq!(bytes.body, STANDARD.decode(PNG).unwrap());
        }
    }
    get(&server, &format!("/api/attachments/{id}/999")).check(404);
}

#[test]
fn journal_account_names_open_counter_account_timeline() {
    let fixture = Fixture::new();
    let server = Server::start(fixture.config()).unwrap();
    let register = get(&server, "/api/journal?q=Trader").ok();
    let row = &register["rows"][0];
    let checking = row["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|account| *account == "Assets:Checking")
        .unwrap();

    let timeline = get(&server, &format!("/api/journal/account?account={checking}")).ok();
    let entry = timeline["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["transaction"]["id"] == row["id"])
        .unwrap();
    let counter_account = entry["transaction"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|account| *account != checking)
        .unwrap();

    let counter_timeline = get(
        &server,
        &format!("/api/journal/account?account={counter_account}"),
    )
    .ok();
    assert_eq!(counter_timeline["account"], "Expenses:Groceries");
    let counter_entry = counter_timeline["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["transaction"]["id"] == row["id"])
        .unwrap();
    assert_eq!(counter_entry["running_balance"]["units"]["USD"], "10.25");
    assert_eq!(
        counter_timeline["summary"]["closing_balance"]["units"]["USD"],
        "12.75"
    );
}

#[test]
fn high_precision_holdings_are_priced_without_rounding_journal_filter_bounds() {
    let fixture = Fixture::new();
    fixture.append(concat!(
        "2026-04-01 open Assets:US:Broker VTI\n",
        "2026-04-02 price VTI 55.54838709677419 USD\n",
        "2026-04-02 * \"Broker purchase\"\n",
        "  Assets:US:Broker 31.000000000001 VTI {55.54838709677419 USD}\n",
        "  Assets:Checking\n",
    ));
    let server = Server::start(fixture.config()).unwrap();
    let holdings = get(&server, "/api/holdings?commodity=VTI&currency=USD").ok();
    let lot = &holdings["lots"][0];
    assert_eq!(lot["market_value"], "1722.000000000055438387");
    assert_eq!(lot["cost_value"], "1722.000000000055438387");
    get(&server, "/api/journal?amount=%3E1.0000000000000000006").check(400);
}

#[test]
fn edits_import_conflict_and_incremental_watch() {
    let fixture = Fixture::new();
    let server = Server::start(fixture.config()).unwrap();
    let addr = server.addr();
    request(
        addr,
        "POST",
        "/api/import/parse",
        &[
            ("Content-Type", "application/json"),
            ("Content-Length", "16777217"),
            ("Expect", "100-continue"),
        ],
        &[],
    )
    .check(413);
    let meta = get(&server, "/api/quick-add/meta").ok();
    let target = meta["target_files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"] == "activity.bean")
        .unwrap()["id"]
        .clone();
    let draft = json!({"target_file":target,"draft":{"date":"2026-03-10","flag":"*","payee":"Corner Bakery","narration":"Quick add via HTTP","postings":[{"account":"Expenses:Groceries","amount":"1.23","commodity":"USD"},{"account":"Assets:Checking"}]}});
    let preview = post(&server, "/api/quick-add/preview", draft.clone()).ok();
    assert!(
        preview["unified_diff"]
            .as_str()
            .unwrap()
            .contains("+2026-03-10 *")
    );
    assert!(
        !fs::read_to_string(&fixture.activity)
            .unwrap()
            .contains("Quick add via HTTP")
    );
    let commit = json!({"preview_id":preview["preview_id"]});
    assert_eq!(
        post(&server, "/api/quick-add/commit", commit.clone()).ok()["count"],
        1
    );
    assert_ne!(post(&server, "/api/quick-add/commit", commit).status, 200);
    assert_eq!(get(&server, "/api/journal?q=Bakery").ok()["total_count"], 1);

    let queue = get(&server, "/api/triage").ok();
    assert_eq!(queue["total_count"], 1);
    let preview = post(&server, "/api/triage/preview", json!({"id":queue["rows"][0]["id"],"revision":queue["revision"],"narration":"Reviewed groceries"})).ok();
    assert!(
        preview["unified_diff"]
            .as_str()
            .unwrap()
            .contains("+2026-01-03 *")
    );
    post(
        &server,
        "/api/triage/commit",
        json!({"preview_id":preview["preview_id"]}),
    )
    .check(200);
    assert_eq!(get(&server, "/api/health").ok()["flagged_count"], 0);

    let sample = post(
        &server,
        "/api/import/sample",
        json!({"target_account":"Assets:Checking"}),
    )
    .ok();
    assert!(!sample["rows"].as_array().unwrap().is_empty());
    let staged = post(&server, "/api/import/parse", json!({"filename":"statement.xml","base64":STANDARD.encode(STATEMENT),"target_account":"Assets:Checking"})).ok();
    assert_eq!(staged["balance_tied"], true);
    assert_eq!(staged["rows"].as_array().unwrap().len(), 2);
    let preview = post(&server, "/api/import/preview", json!({"import_id":staged["import_id"],"target_file":target,"rows":[{"index":0,"selected":true,"account":"Expenses:Groceries"},{"index":1,"selected":true,"account":"Expenses:Groceries"}]})).ok();
    assert_eq!(preview["count"], 2);
    assert_eq!(
        post(
            &server,
            "/api/import/commit",
            json!({"preview_id":preview["preview_id"]})
        )
        .ok()["count"],
        2
    );
    assert_eq!(
        get(&server, "/api/journal?q=Bookshop").ok()["total_count"],
        1
    );

    // Manifest-bound target IDs are refreshed before making a new preview.
    let meta = get(&server, "/api/quick-add/meta").ok();
    let target = meta["target_files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["path"] == "activity.bean")
        .unwrap()["id"]
        .clone();
    let mut draft = draft;
    draft["target_file"] = target;
    let preview = post(&server, "/api/quick-add/preview", draft).ok();
    let old = get(&server, "/api/health").ok();
    fixture.append(EXTERNAL_TXN);
    let conflict = post(
        &server,
        "/api/quick-add/commit",
        json!({"preview_id":preview["preview_id"]}),
    );
    conflict.check(409);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let health = get(&server, "/api/health").ok();
        if health["revision"].as_u64().unwrap() > old["revision"].as_u64().unwrap() {
            assert_eq!(
                health["counts"]["transaction"],
                old["counts"]["transaction"].as_u64().unwrap() + 1
            );
            assert_eq!(health["load_metrics"]["incremental"], true);
            assert_eq!(health["load_metrics"]["delta_txns"], 1);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "watcher did not publish the external edit"
        );
        thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(
        get(&server, "/api/journal?q=Watcher").ok()["total_count"],
        1
    );
    let timeline = get(
        &server,
        "/api/journal/account?account=Assets:Checking&from=2026-04-02",
    )
    .ok();
    assert_eq!(timeline["items"][0]["status"], "FAIL");
    post(&server, "/api/cache/rebuild", json!({})).check(200);
    assert_eq!(
        get(&server, "/api/health").ok()["load_metrics"]["incremental"],
        false
    );
}

#[test]
fn failed_assertion_and_redacted_source() {
    let fixture = Fixture::new();
    fixture.append("2026-04-01 balance Assets:Checking 0.00 USD\n");
    fixture.append("2026-04-02 * \"Fixture\" \"Imported from /home/example/downloads/export.csv\"\n  Expenses:Groceries 1.00 USD\n  Assets:Checking -1.00 USD\n");
    let server = Server::start(ServeConfig {
        watch: false,
        ..fixture.config()
    })
    .unwrap();
    let timeline = get(
        &server,
        "/api/journal/account?account=Assets:Checking&from=2026-04-01",
    )
    .ok();
    assert_eq!(timeline["items"][0]["status"], "FAIL");
    let journal = get(&server, "/api/journal?q=Fixture").ok();
    let id = &journal["rows"][0]["id"];
    let id = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
    let response = get(&server, &format!("/api/txn/{id}"));
    response.check(200);
    assert!(
        !String::from_utf8(response.body)
            .unwrap()
            .contains("/home/example")
    );
    let revision = get(&server, "/api/health").ok()["revision"].clone();
    fixture.append("2026-04-03 note Assets:Checking \"Not indexed without watching\"\n");
    thread::sleep(Duration::from_millis(1400));
    assert_eq!(get(&server, "/api/health").ok()["revision"], revision);
}
