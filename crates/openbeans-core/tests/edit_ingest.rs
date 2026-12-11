#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use chrono::NaiveDate;
use openbeans_core::attachments::{
    AttachmentKind, AttachmentStatus, DocumentDirective, resolve_transaction_attachments,
};
use openbeans_core::import::{
    ImportRowStatus, StatementFormat, SuggestionSource, default_categorization_rules,
    detect_statement_format, learn_payee_accounts, load_rules_from_json, load_rules_from_toml,
    parse_statement, parse_statement_decimal, parse_statement_with_format, stage_import,
};
use openbeans_core::writer::{
    DraftPosting, NewTransactionDraft, WriterError, commit_preview, preview_append_batch,
    preview_append_transaction, preview_patch_transaction_fields, preview_patch_transaction_flag,
    sha256_hex,
};
use openbeans_core::{Decimal, Entry, Severity, load};

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn day(value: &str) -> NaiveDate {
    value.parse().unwrap()
}

// ============================================================================
// 1. Writer Tests: Validation, Hash-Conflict Refusal, Atomic Append, Exact Patch
// ============================================================================

#[test]
fn writer_validate_and_format_checks_balance_and_interpolation() {
    let balanced = NewTransactionDraft {
        date: day("2026-03-15"),
        flag: '*',
        payee: Some("Trader Joe's".to_owned()),
        narration: "Weekly groceries".to_owned(),
        tags: vec!["groceries".to_owned(), "#weekly".to_owned()],
        links: vec!["inv-42".to_owned()],
        postings: vec![
            DraftPosting {
                account: "Assets:US:Chase:Checking".to_owned(),
                amount: Some("-84.65".to_owned()),
                commodity: Some("USD".to_owned()),
                ..DraftPosting::default()
            },
            DraftPosting {
                account: "Expenses:Food:Groceries".to_owned(),
                ..DraftPosting::default()
            },
        ],
        metadata: vec![("bank-ref".to_owned(), "TX-9981".to_owned())],
    };

    let formatted = balanced.validate_and_format().unwrap();
    assert!(formatted.starts_with(
        "2026-03-15 * \"Trader Joe's\" \"Weekly groceries\" #groceries #weekly ^inv-42\n"
    ));
    assert!(formatted.contains("  bank-ref: \"TX-9981\"\n"));
    assert!(formatted.contains("-84.65 USD\n"));
    assert!(formatted.contains("  Expenses:Food:Groceries\n"));

    // Rejects unbalanced explicit postings
    let unbalanced = NewTransactionDraft {
        date: day("2026-03-15"),
        flag: '*',
        payee: None,
        narration: "Broken".to_owned(),
        tags: vec![],
        links: vec![],
        postings: vec![
            DraftPosting {
                account: "Assets:US:Chase:Checking".to_owned(),
                amount: Some("-50.00".to_owned()),
                commodity: Some("USD".to_owned()),
                ..DraftPosting::default()
            },
            DraftPosting {
                account: "Expenses:Food:Groceries".to_owned(),
                amount: Some("40.00".to_owned()),
                commodity: Some("USD".to_owned()),
                ..DraftPosting::default()
            },
        ],
        metadata: vec![],
    };
    assert!(matches!(
        unbalanced.validate_and_format(),
        Err(WriterError::Validation(_))
    ));

    // Rejects >1 interpolated posting
    let two_elided = NewTransactionDraft {
        date: day("2026-03-15"),
        flag: '!',
        payee: None,
        narration: "Two elided".to_owned(),
        tags: vec![],
        links: vec![],
        postings: vec![
            DraftPosting {
                account: "Assets:US:Chase:Checking".to_owned(),
                ..DraftPosting::default()
            },
            DraftPosting {
                account: "Expenses:Food:Groceries".to_owned(),
                ..DraftPosting::default()
            },
        ],
        metadata: vec![],
    };
    assert!(matches!(
        two_elided.validate_and_format(),
        Err(WriterError::Validation(_))
    ));

    // Rejects invalid flag
    let bad_flag = NewTransactionDraft {
        flag: 'X',
        ..balanced.clone()
    };
    assert!(matches!(
        bad_flag.validate_and_format(),
        Err(WriterError::InvalidFlag('X'))
    ));
}

#[test]
fn writer_atomic_append_and_hash_conflict_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("main.beancount");
    let initial = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "2026-01-01 open Assets:US:Chase:Checking USD\n",
        "2026-01-01 open Expenses:Food:Groceries USD\n",
    );
    fs::write(&ledger_path, initial).unwrap();

    let draft = NewTransactionDraft {
        date: day("2026-03-10"),
        flag: '!',
        payee: Some("Whole Foods Market".to_owned()),
        narration: "Lunch".to_owned(),
        tags: vec![],
        links: vec![],
        postings: vec![
            DraftPosting {
                account: "Assets:US:Chase:Checking".to_owned(),
                amount: Some("-18.40".to_owned()),
                commodity: Some("USD".to_owned()),
                ..DraftPosting::default()
            },
            DraftPosting {
                account: "Expenses:Food:Groceries".to_owned(),
                ..DraftPosting::default()
            },
        ],
        metadata: vec![],
    };

    let preview = preview_append_transaction(&ledger_path, &draft).unwrap();
    assert_eq!(preview.expected_sha256, sha256_hex(initial.as_bytes()));
    assert_eq!(preview.target_file, ledger_path);
    assert!(
        preview
            .unified_diff
            .starts_with("--- a/main.beancount\n+++ b/main.beancount\n")
    );
    assert!(
        preview
            .unified_diff
            .contains("+2026-03-10 ! \"Whole Foods Market\" \"Lunch\"")
    );

    // Simulate external editor changing a single byte before commit.
    let external_edit = format!("{initial}; external note\n");
    fs::write(&ledger_path, &external_edit).unwrap();

    let conflict = commit_preview(&preview);
    assert!(matches!(conflict, Err(WriterError::Conflict { .. })));
    // Confirm external edit was NOT clobbered.
    assert_eq!(fs::read_to_string(&ledger_path).unwrap(), external_edit);

    // Re-preview against fresh file and commit cleanly.
    let fresh_preview = preview_append_transaction(&ledger_path, &draft).unwrap();
    let receipt = commit_preview(&fresh_preview).unwrap();
    assert_eq!(
        receipt.previous_sha256,
        sha256_hex(external_edit.as_bytes())
    );
    assert_eq!(
        receipt.new_sha256,
        sha256_hex(fs::read(&ledger_path).unwrap().as_slice())
    );

    let loaded = load(&ledger_path);
    assert!(
        loaded
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error)
    );
    assert_eq!(loaded.transactions().count(), 1);
    let txn = loaded.transactions().next().unwrap();
    assert_eq!(txn.flag, '!');
    assert_eq!(txn.payee.as_deref(), Some("Whole Foods Market"));
}

#[test]
fn writer_patch_flag_preserves_every_other_byte_and_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("triage.beancount");
    let raw = concat!(
        "2026-01-01 open Assets:US:Chase:Checking USD\r\n",
        "2026-01-01 open Expenses:Transport:Transit USD\r\n",
        "\r\n",
        "2026-03-12  !  \"Amtrak\" \"Boston to New York\" #commute ; preserve this exact comment\r\n",
        "  bank-ref: \"AMTRAK-001\"\r\n",
        "  Assets:US:Chase:Checking    -52.00 USD  ; keep spacing\r\n",
        "    note: \"rail pass\"\r\n",
        "  Expenses:Transport:Transit\r\n",
    );
    fs::write(&ledger_path, raw).unwrap();

    let ledger = load(&ledger_path);
    let txn = ledger.transactions().next().unwrap();
    assert_eq!(txn.flag, '!');

    let preview = preview_patch_transaction_flag(&txn.span, '*').unwrap();
    let receipt = commit_preview(&preview).unwrap();
    assert_ne!(receipt.previous_sha256, receipt.new_sha256);

    let updated = fs::read_to_string(&ledger_path).unwrap();
    let expected = raw.replacen("2026-03-12  !  ", "2026-03-12  *  ", 1);
    assert_eq!(updated, expected);
    assert_eq!(updated.len(), raw.len());
}

#[test]
fn writer_patch_fields_for_inline_triage_categorization() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("inline.beancount");
    let raw = concat!(
        "2026-01-01 open Assets:US:Chase:Checking USD\n",
        "2026-01-01 open Expenses:Uncategorized USD\n",
        "2026-01-01 open Expenses:Food:Dining USD\n",
        "\n",
        "2026-03-14 ! \"Blue Bottle Coffee\" \"POS 991234\" #coffee ; inline comment\n",
        "  bank-ref: \"REF-7\"\n",
        "  ^receipt #local ; keep these labels\n",
        "  Assets:US:Chase:Checking   -14.50 USD\n",
        "# Do not absorb the following posting: \"\n",
        "  # Expenses:Uncategorized  ; needs category\n",
    );
    fs::write(&ledger_path, raw).unwrap();

    let ledger = load(&ledger_path);
    let txn = ledger.transactions().next().unwrap();

    let preview = preview_patch_transaction_fields(
        &txn.span,
        Some('*'),
        Some("Espresso & croissant"),
        &[(1, "Expenses:Food:Dining".to_owned())],
    )
    .unwrap();
    commit_preview(&preview).unwrap();

    let updated = fs::read_to_string(&ledger_path).unwrap();
    let expected = raw
        .replace(
            "! \"Blue Bottle Coffee\" \"POS 991234\"",
            "* \"Blue Bottle Coffee\" \"Espresso & croissant\"",
        )
        .replace("  # Expenses:Uncategorized", "  # Expenses:Food:Dining");
    assert_eq!(updated, expected);

    let reloaded = load(&ledger_path);
    assert!(
        reloaded
            .diagnostics
            .iter()
            .all(|diag| diag.severity != Severity::Error)
    );
    let patched = reloaded.transactions().next().unwrap();
    assert_eq!(patched.flag, '*');
    assert_eq!(patched.payee.as_deref(), Some("Blue Bottle Coffee"));
    assert_eq!(patched.narration, "Espresso & croissant");
    assert_eq!(patched.postings[1].account, "Expenses:Food:Dining");
    assert_eq!(patched.postings[1].flag, Some('#'));
    assert_eq!(patched.links, ["receipt"]);
}

#[test]
fn writer_commit_refuses_syntax_corrupted_preview() {
    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("safe.beancount");
    let initial = "2026-01-01 open Assets:Cash USD\n";
    fs::write(&ledger_path, initial).unwrap();

    let bad_preview = openbeans_core::writer::FileEditPreview {
        target_file: ledger_path.clone(),
        expected_sha256: sha256_hex(initial.as_bytes()),
        unified_diff: String::new(),
        resulting_content: format!("{initial}\n2026-03-15 * \"unterminated\n"),
    };

    assert!(matches!(
        commit_preview(&bad_preview),
        Err(WriterError::ParseValidationFailed(_))
    ));
    assert_eq!(fs::read_to_string(&ledger_path).unwrap(), initial);
}

// ============================================================================
// 2. Import Tests: Exact Decimals, camt.053, MT940, CSVs, Rules, Dedup, Stage
// ============================================================================

#[test]
fn import_exact_decimal_parsing_handles_us_and_international_formats() {
    assert_eq!(parse_statement_decimal("1'234.50").unwrap(), d("1234.50"));
    assert_eq!(
        parse_statement_decimal("-12'345.67").unwrap(),
        d("-12345.67")
    );
    assert_eq!(
        parse_statement_decimal("1\u{2019}234.50").unwrap(),
        d("1234.50")
    );
    assert_eq!(parse_statement_decimal("1.234,50").unwrap(), d("1234.50"));
    assert_eq!(parse_statement_decimal("42,50").unwrap(), d("42.50"));
    assert_eq!(parse_statement_decimal("1,234.50").unwrap(), d("1234.50"));
    assert_eq!(parse_statement_decimal("(89.95)").unwrap(), d("-89.95"));
    assert_eq!(
        parse_statement_decimal("1 234 567.89").unwrap(),
        d("1234567.89")
    );
}

#[test]
fn import_camt053_xml_parses_entries_and_ties_balances() {
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08">
  <BkToCstmrStmt>
    <Stmt>
      <Acct>
        <Id><Othr><Id>0000001234</Id></Othr></Id>
        <Ccy>USD</Ccy>
      </Acct>
      <Bal>
        <Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">10000.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-03-01</Dt></Dt>
      </Bal>
      <Bal>
        <Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">14862.55</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <Dt><Dt>2026-03-31</Dt></Dt>
      </Bal>
      <Ntry>
        <NtryRef>NTRY-001</NtryRef>
        <Amt Ccy="USD">137.45</Amt>
        <CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-05</Dt></BookgDt>
        <ValDt><Dt>2026-03-05</Dt></ValDt>
        <AcctSvcrRef>CHECKING-20260305-1</AcctSvcrRef>
        <NtryDtls>
          <TxDtls>
            <Refs>
              <EndToEndId>E2E-GROCERY-1</EndToEndId>
            </Refs>
            <RltdPties>
              <Cdtr><Nm>Trader Joe's</Nm></Cdtr>
            </RltdPties>
            <RmtInf>
              <Ustrd>Card purchase at Trader Joe's</Ustrd>
            </RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
      <Ntry>
        <NtryRef>NTRY-002</NtryRef>
        <Amt Ccy="USD">5000.00</Amt>
        <CdtDbtInd>CRDT</CdtDbtInd>
        <BookgDt><Dt>2026-03-25</Dt></BookgDt>
        <ValDt><Dt>2026-03-25</Dt></ValDt>
        <AcctSvcrRef>CHECKING-20260325-2</AcctSvcrRef>
        <NtryDtls>
          <TxDtls>
            <RltdPties>
              <Dbtr><Nm>Example Systems Inc.</Nm></Dbtr>
            </RltdPties>
            <RmtInf>
              <Ustrd>March payroll</Ustrd>
              <Strd><CdtrRefInf><Ref>PAYROLL-2026-03-25</Ref></CdtrRefInf></Strd>
            </RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
    </Stmt>
  </BkToCstmrStmt>
</Document>"#;

    assert_eq!(
        detect_statement_format(Path::new("checking-march.xml"), xml).unwrap(),
        StatementFormat::Camt053
    );
    let parsed = parse_statement(Path::new("checking-march.xml"), xml).unwrap();
    assert_eq!(parsed.account_iban_or_id.as_deref(), Some("0000001234"));
    assert_eq!(parsed.currency.as_deref(), Some("USD"));
    assert_eq!(parsed.balance_tied, Some(true));
    assert!(parsed.warnings.is_empty());
    assert_eq!(parsed.entries.len(), 2);

    assert_eq!(parsed.entries[0].booking_date, day("2026-03-05"));
    assert_eq!(parsed.entries[0].amount.number, d("-137.45"));
    assert_eq!(parsed.entries[0].amount.commodity, "USD");
    assert_eq!(parsed.entries[0].payee.as_deref(), Some("Trader Joe's"));
    assert_eq!(parsed.entries[0].entry_ref.as_deref(), Some("NTRY-001"));
    assert_eq!(
        parsed.entries[0].account_servicer_ref.as_deref(),
        Some("CHECKING-20260305-1")
    );

    assert_eq!(parsed.entries[1].amount.number, d("5000.00"));
    assert_eq!(
        parsed.entries[1].payee.as_deref(),
        Some("Example Systems Inc.")
    );
    assert_eq!(
        parsed.entries[1].reference.as_deref(),
        Some("PAYROLL-2026-03-25")
    );

    // Tampered closing balance should report balance_tied == Some(false)
    let broken_xml = String::from_utf8(xml.to_vec())
        .unwrap()
        .replace("14862.55", "14900.00");
    let broken = parse_statement(Path::new("broken.xml"), broken_xml.as_bytes()).unwrap();
    assert_eq!(broken.balance_tied, Some(false));
    assert!(!broken.warnings.is_empty());
}

#[test]
fn import_mt940_parses_entries_and_verifies_balance() {
    let mt940 = concat!(
        ":20:STMT202603\r\n",
        ":25:0000001234\r\n",
        ":28C:00012/001\r\n",
        ":60F:C260301USD2500,00\r\n",
        ":61:2603040304D48,50NTRFAMTRAK-REF//BANKREF1\r\n",
        ":86:?00DEBIT?20Amtrak ticket Boston-New York?32Amtrak\r\n",
        ":61:2603100310C150,00NTRFNONREF//BANKREF2\r\n",
        ":86:Refund from REI\r\n",
        "Order 8821\r\n",
        ":62F:C260331USD2601,50\r\n",
        "-\r\n",
    );

    assert_eq!(
        detect_statement_format(Path::new("checking.sta"), mt940.as_bytes()).unwrap(),
        StatementFormat::Mt940
    );
    let parsed = parse_statement(Path::new("checking.sta"), mt940.as_bytes()).unwrap();
    assert_eq!(parsed.balance_tied, Some(true));
    assert_eq!(parsed.entries.len(), 2);

    assert_eq!(parsed.entries[0].booking_date, day("2026-03-04"));
    assert_eq!(parsed.entries[0].amount.number, d("-48.50"));
    assert_eq!(parsed.entries[0].payee.as_deref(), Some("Amtrak"));
    assert_eq!(parsed.entries[0].narration, "Amtrak ticket Boston-New York");
    assert_eq!(
        parsed.entries[0].account_servicer_ref.as_deref(),
        Some("BANKREF1")
    );

    assert_eq!(parsed.entries[1].amount.number, d("150.00"));
    assert_eq!(parsed.entries[1].narration, "Refund from REI Order 8821");
}

#[test]
fn import_csv_generic_compatibility_and_international_profiles() {
    // 1. Signed wallet export with original currency and subject
    let wallet_csv = concat!(
        "Date;Amount;Original amount;Original currency;Exchange rate;Description;Subject;Category\n",
        "2026-03-02;-12.90;-13.50;EUR;0.9556;Spotify;Monthly Plan;media\n",
        "2026-03-05;-1'250.00;;;;Trader Joe's;Groceries;food\n",
    );
    let wallet = parse_statement(Path::new("wallet.csv"), wallet_csv.as_bytes()).unwrap();
    assert_eq!(wallet.format, StatementFormat::CsvGeneric);
    assert_eq!(wallet.entries.len(), 2);
    assert_eq!(wallet.entries[0].amount.number, d("-12.90"));
    assert_eq!(wallet.entries[0].narration, "Spotify - Monthly Plan");
    assert_eq!(
        wallet.entries[0]
            .original_amount
            .as_ref()
            .unwrap()
            .commodity,
        "EUR"
    );
    assert_eq!(wallet.entries[1].amount.number, d("-1250.00"));

    // 2. Card export with compact metadata headers
    let card_csv = concat!(
        "TransactionID,Date,ValutaDate,Amount,Currency,OriginalAmount,OriginalCurrency,Merchant,PFMCategoryID\n",
        "CARD-101,06.03.2026,07.03.2026,-64.20,USD,,,Target,groceries\n",
    );
    let card = parse_statement(Path::new("card.csv"), card_csv.as_bytes()).unwrap();
    assert_eq!(card.format, StatementFormat::CsvGeneric);
    assert_eq!(card.entries.len(), 1);
    assert_eq!(card.entries[0].booking_date, day("2026-03-06"));
    assert_eq!(card.entries[0].value_date, Some(day("2026-03-07")));
    assert_eq!(card.entries[0].amount.number, d("-64.20"));
    assert_eq!(card.entries[0].raw_category.as_deref(), Some("groceries"));
    assert_eq!(card.entries[0].reference.as_deref(), Some("CARD-101"));

    // 3. Split debit/credit export with preamble, grouped figures and balance tie-out
    let bank_csv = concat!(
        "Account number;00000123\n",
        "IBAN;GB00TEST00000000000000\n",
        "Currency;USD\n",
        "Opening balance;5'000.00\n",
        "Closing balance;3'650.25\n",
        "\n",
        "Trade date;Booking date;Value date;Currency;Debit;Credit;Balance;Transaction no.;Description1;Description2;Description3\n",
        "08.03.2026;08.03.2026;08.03.2026;USD;1'349.75;;3'650.25;BANK-TX-1;Oak Street Apartments;March rent;\n",
    );
    let bank = parse_statement(Path::new("bank.csv"), bank_csv.as_bytes()).unwrap();
    assert_eq!(bank.format, StatementFormat::CsvGeneric);
    assert_eq!(
        bank.account_iban_or_id.as_deref(),
        Some("GB00TEST00000000000000")
    );
    assert_eq!(bank.balance_tied, Some(true));
    assert_eq!(bank.entries.len(), 1);
    assert_eq!(bank.entries[0].amount.number, d("-1349.75"));

    // 4. Revolut (skips REVERTED, keeps exact Fee)
    let revolut_csv = concat!(
        "Type,Product,Started Date,Completed Date,Description,Amount,Fee,Currency,State,Balance\n",
        "CARD_PAYMENT,Current,2026-03-09 10:15:00,2026-03-09 12:00:00,Starbucks,-6.50,0.25,USD,COMPLETED,493.25\n",
        "CARD_PAYMENT,Current,2026-03-09 11:00:00,,Declined Shop,-20.00,0.00,USD,REVERTED,493.25\n",
    );
    let revolut = parse_statement(Path::new("revolut.csv"), revolut_csv.as_bytes()).unwrap();
    assert_eq!(revolut.format, StatementFormat::CsvRevolut);
    assert_eq!(revolut.entries.len(), 1);
    assert_eq!(revolut.warnings.len(), 1);
    assert_eq!(revolut.entries[0].amount.number, d("-6.50"));
    assert_eq!(revolut.entries[0].fee.as_ref().unwrap().number, d("0.25"));

    // 5. IBKR Activity CSV
    let ibkr_csv = concat!(
        "Statement,Header,Field Name,Field Value\n",
        "Account Information,Data,Account,U0000001\n",
        "Account Information,Data,Base Currency,USD\n",
        "Dividends,Header,Currency,Date,Description,Amount\n",
        "Dividends,Data,USD,2026-03-15,VTI Cash Dividend,124.80\n",
        "Dividends,Data,Total,,,124.80\n",
    );
    let ibkr = parse_statement(Path::new("ibkr.csv"), ibkr_csv.as_bytes()).unwrap();
    assert_eq!(ibkr.format, StatementFormat::CsvIbkr);
    assert_eq!(ibkr.account_iban_or_id.as_deref(), Some("U0000001"));
    assert_eq!(ibkr.entries.len(), 1);
    assert_eq!(ibkr.entries[0].amount.number, d("124.80"));
    assert_eq!(ibkr.entries[0].amount.commodity, "USD");

    // 6. Generic CSV with Debit/Credit
    let generic_csv = concat!(
        "Date,Payee,Description,Debit,Credit,Currency\n",
        "2026-03-11,Local Bakery,Bread & Coffee,-9.80,,\n",
        "2026-03-12,Friend,Dinner split,,35.00,eur\n",
    );
    let generic = parse_statement(Path::new("generic.csv"), generic_csv.as_bytes()).unwrap();
    assert_eq!(generic.format, StatementFormat::CsvGeneric);
    assert_eq!(generic.entries.len(), 2);
    assert_eq!(generic.entries[0].amount.number, d("-9.80"));
    assert_eq!(generic.entries[0].amount.commodity, "USD");
    assert_eq!(generic.entries[1].amount.number, d("35.00"));
    assert_eq!(generic.entries[1].amount.commodity, "EUR");
}

#[test]
fn import_chase_checking_and_card_keep_signed_amounts_and_us_dates() {
    let checking = concat!(
        "Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\r\n",
        "DEBIT,03/05/2026,TRADER JOE'S,-64.80,DEBIT_CARD,935.20,\r\n",
        "CREDIT,03/06/2026,ACH PAYROLL,1200.00,ACH_CREDIT,2135.20,\r\n",
    );
    let parsed = parse_statement(Path::new("checking.csv"), checking.as_bytes()).unwrap();
    assert_eq!(parsed.format, StatementFormat::CsvChase);
    assert_eq!(parsed.currency.as_deref(), Some("USD"));
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].booking_date, day("2026-03-05"));
    assert_eq!(parsed.entries[0].amount.number, d("-64.80"));
    assert_eq!(parsed.entries[0].payee.as_deref(), Some("TRADER JOE'S"));
    assert_eq!(parsed.entries[1].amount.number, d("1200.00"));

    let staged = stage_import(
        parsed,
        &openbeans_core::Ledger::default(),
        "Assets:US:Chase:Checking",
        &default_categorization_rules(),
    )
    .unwrap();
    assert_eq!(staged.rows[0].suggested_account, "Expenses:Food:Groceries");
    assert_eq!(staged.rows[1].suggested_account, "Income:US:Salary");

    let card = concat!(
        "Transaction Date,Post Date,Description,Category,Type,Amount,Memo\n",
        "03/05/2026,03/07/2026,WHOLE FOODS MARKET,Groceries,Sale,-27.95,\n",
        "03/08/2026,03/09/2026,AUTOMATIC PAYMENT,,Payment,75.00,\n",
        "03/10/2026,03/11/2026,TARGET,Shopping,Return,+10.25,\n",
    );
    let parsed = parse_statement(Path::new("card.csv"), card.as_bytes()).unwrap();
    assert_eq!(parsed.format, StatementFormat::CsvChase);
    assert_eq!(parsed.entries.len(), 3);
    assert_eq!(parsed.entries[0].booking_date, day("2026-03-07"));
    assert_eq!(parsed.entries[0].value_date, Some(day("2026-03-05")));
    assert_eq!(parsed.entries[0].amount.number, d("-27.95"));
    assert_eq!(parsed.entries[0].raw_category.as_deref(), Some("Groceries"));
    assert_eq!(parsed.entries[1].amount.number, d("75.00"));
    assert_eq!(parsed.entries[2].amount.number, d("10.25"));
}

#[test]
fn import_amex_reverses_charge_convention_without_changing_generic_csvs() {
    let extended = concat!(
        "Date,Description,Card Member,Account #,Amount,Extended Details,Appears On Your Statement As,Address,City/State,Zip Code,Country,Reference,Category\n",
        "04/05/2026,HOME DEPOT,Cardholder,-00001,42.90,,HOME DEPOT,,,,US,REF-A,Merchandise\n",
        "04/06/2026,PAYMENT - THANK YOU,Cardholder,-00001,-100.00,,,,,,US,REF-B,\n",
        "04/07/26,HOME DEPOT REFUND,Cardholder,-00001,($12.50),,HOME DEPOT,,,,US,REF-C,Merchandise\n",
    );
    let parsed = parse_statement(Path::new("activity.csv"), extended.as_bytes()).unwrap();
    assert_eq!(parsed.format, StatementFormat::CsvAmex);
    assert_eq!(parsed.account_iban_or_id.as_deref(), Some("-00001"));
    assert_eq!(parsed.entries.len(), 3);
    assert_eq!(parsed.entries[0].booking_date, day("2026-04-05"));
    assert_eq!(parsed.entries[0].amount.number, d("-42.90"));
    assert_eq!(parsed.entries[0].amount.commodity, "USD");
    assert_eq!(parsed.entries[0].reference.as_deref(), Some("REF-A"));
    assert_eq!(parsed.entries[1].amount.number, d("100.00"));
    assert_eq!(parsed.entries[2].booking_date, day("2026-04-07"));
    assert_eq!(parsed.entries[2].amount.number, d("12.50"));

    let short = b"Date,Description,Amount\n04/05/2026,Target,42.90\n";
    let generic = parse_statement(Path::new("activity.csv"), short).unwrap();
    assert_eq!(generic.format, StatementFormat::CsvGeneric);
    assert_eq!(generic.entries[0].booking_date, day("2026-04-05"));
    assert_eq!(generic.entries[0].amount.number, d("42.90"));
    let named = parse_statement(Path::new("amex-activity.csv"), short).unwrap();
    assert_eq!(named.format, StatementFormat::CsvAmex);
    let explicit = parse_statement_with_format(StatementFormat::CsvAmex, short).unwrap();
    assert_eq!(named.entries, explicit.entries);
    assert_eq!(explicit.entries[0].amount.number, d("-42.90"));
}

#[test]
fn import_fidelity_uses_net_cash_and_keeps_optional_settlement_date() {
    let csv = concat!(
        "\u{feff}Run Date,Account,Account Number,Action,Symbol,Description,Type,Price ($),Quantity,Commission ($),Fees ($),Accrued Interest ($),Amount ($),Cash Balance ($),Settlement Date\n",
        "03/04/2026,Individual Brokerage,000123456,YOU BOUGHT,VTI,VANGUARD TOTAL STOCK MARKET ETF,Cash,250.25,5,0.00,0.05,,\"-$1,251.30\",100.00,03/05/2026\n",
        "03/06/2026,Individual Brokerage,000123456,DIVIDEND RECEIVED,VTI,VANGUARD TOTAL STOCK MARKET ETF,Cash,,,,,,20.01,120.01,\n",
        "\nThe data and information in this spreadsheet is provided for your use, not for distribution.\n",
    );
    let parsed = parse_statement(Path::new("history.csv"), csv.as_bytes()).unwrap();
    assert_eq!(parsed.format, StatementFormat::CsvFidelity);
    assert_eq!(parsed.account_iban_or_id.as_deref(), Some("000123456"));
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].booking_date, day("2026-03-04"));
    assert_eq!(parsed.entries[0].value_date, Some(day("2026-03-05")));
    assert_eq!(parsed.entries[0].amount.number, d("-1251.30"));
    assert_eq!(parsed.entries[0].amount.commodity, "USD");
    assert!(
        parsed.entries[0].fee.is_none(),
        "net cash already includes the fee"
    );
    assert_eq!(parsed.entries[1].amount.number, d("20.01"));
    assert!(parsed.entries[1].value_date.is_none());
}

#[test]
fn import_vanguard_finds_transactions_after_holdings_and_uses_net_cash() {
    let mut csv =
        "Account Number,Investment Name,Symbol,Shares,Share Price,Total Value\n".to_owned();
    for _ in 0..30 {
        csv.push_str("00098765,VANGUARD TOTAL STOCK MARKET ETF,VTI,5,250.00,1250.00\n");
    }
    csv.push_str(concat!(
        "\nAccount Number,Trade Date,Settlement Date,Transaction Type,Transaction Description,Investment Name,Symbol,Shares,Share Price,Principal Amount,Commission Fees,Net Amount\n",
        "00012345,05/06/2026,05/07/2026,Buy,Purchase,VANGUARD TOTAL STOCK MARKET ETF,VTI,1,250.25,-250.25,0.05,-250.30\n",
        "00012345,05/08/2026,05/11/2026,Sell,Sale,VANGUARD TOTAL STOCK MARKET ETF,VTI,-1,251.40,251.40,0.03,251.37\n",
    ));
    let parsed = parse_statement(Path::new("export.csv"), csv.as_bytes()).unwrap();
    assert_eq!(parsed.format, StatementFormat::CsvVanguard);
    assert_eq!(parsed.account_iban_or_id.as_deref(), Some("00012345"));
    assert_eq!(parsed.currency.as_deref(), Some("USD"));
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(parsed.entries[0].booking_date, day("2026-05-06"));
    assert_eq!(parsed.entries[0].value_date, Some(day("2026-05-07")));
    assert_eq!(parsed.entries[0].amount.number, d("-250.30"));
    assert_eq!(parsed.entries[0].raw_category.as_deref(), Some("Buy"));
    assert_eq!(parsed.entries[1].amount.number, d("251.37"));
}

#[test]
fn import_rules_toml_json_and_payee_history_learning_and_dedup_staging() {
    // Load custom TOML and JSON rules
    let toml_rules = load_rules_from_toml(
        r#"
[[rules]]
name = "Specialty Coffee"
pattern = "riverbend coffee|oak cafe"
account = "Expenses:Food:Coffee"
tags = ["coffee"]
priority = 10
"#,
    )
    .unwrap();
    assert_eq!(toml_rules.len(), 1);
    assert_eq!(toml_rules[0].account, "Expenses:Food:Coffee");

    let json_rules = load_rules_from_json(
        r#"[{"name":"Gym","pattern":"community fitness","account":"Expenses:Health:Gym","tags":["fitness"]}]"#,
    )
    .unwrap();
    assert_eq!(json_rules.len(), 1);

    // Build an existing ledger with:
    // - Repeated custom payee ("Oak Street Bakery") -> Expenses:Food:Bakery (for payee learning)
    // - Existing Starbucks purchase on 2026-03-10 for -5.50 USD (for 1-to-1 duplicate test)
    // - Existing opposite-signed posting on Assets:US:Ally:HighYieldSavings for +500.00 USD on 2026-03-12 (for transfer candidate)
    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("ledger.beancount");
    let ledger_text = concat!(
        "option \"operating_currency\" \"USD\"\n",
        "2026-01-01 open Assets:US:Chase:Checking USD\n",
        "2026-01-01 open Assets:US:Ally:HighYieldSavings USD\n",
        "2026-01-01 open Expenses:Food:Bakery USD\n",
        "2026-01-01 open Expenses:Food:Coffee USD\n",
        "2026-01-01 open Expenses:Food:Dining USD\n",
        "2026-01-01 open Expenses:Food:Groceries USD\n",
        "2026-01-01 open Expenses:Su\u{62}scriptions:Digital USD\n",
        "2026-01-01 open Equity:Transfers USD\n",
        "\n",
        "2026-02-01 * \"Oak Street Bakery\" \"Bread\"\n",
        "  Assets:US:Chase:Checking  -7.20 USD\n",
        "  Expenses:Food:Bakery\n",
        "\n",
        "2026-02-15 * \"Oak Street Bakery\" \"Rolls\"\n",
        "  Assets:US:Chase:Checking  -6.40 USD\n",
        "  Expenses:Food:Bakery\n",
        "\n",
        "2026-03-10 * \"Starbucks\" \"Morning latte\"\n",
        "  Assets:US:Chase:Checking  -5.50 USD\n",
        "  Expenses:Food:Dining\n",
        "\n",
        "2026-03-12 * \"Monthly transfer\" \"To savings\"\n",
        "  Assets:US:Ally:HighYieldSavings  500.00 USD\n",
        "  Equity:Transfers\n",
    );
    fs::write(&ledger_path, ledger_text).unwrap();
    let ledger = load(&ledger_path);

    let learned = learn_payee_accounts(&ledger);
    assert_eq!(
        learned.get("oak street bakery").map(String::as_str),
        Some("Expenses:Food:Bakery")
    );

    // Statement has:
    // Row 0: Starbucks -5.50 on 2026-03-10 -> PossibleDuplicate (matches existing txn)
    // Row 1: Starbucks -5.50 on 2026-03-10 -> New! (legitimate 2nd identical purchase same day!)
    // Row 2: Oak Street Bakery -8.10 on 2026-03-11 -> New, learned Expenses:Food:Bakery
    // Row 3: Riverbend Coffee -6.00 on 2026-03-11 -> New, TOML rule Expenses:Food:Coffee + #coffee
    // Row 4: Spotify -12.90 on 2026-03-12 -> New, digital services rule.
    // Row 5: Transfer -500.00 on 2026-03-13 -> TransferCandidate { counterpart_account: Assets:US:Ally:HighYieldSavings }
    let csv_bytes = concat!(
        "Date;Amount;Original amount;Original currency;Exchange rate;Description;Subject;Category\n",
        "2026-03-10;-5.50;;;;Starbucks;Morning latte;\n",
        "2026-03-10;-5.50;;;;Starbucks;Afternoon latte;\n",
        "2026-03-11;-8.10;;;;Oak Street Bakery;Croissants;\n",
        "2026-03-11;-6.00;;;;Riverbend Coffee;Flat white;\n",
        "2026-03-12;-12.90;;;;Spotify;Premium;\n",
        "2026-03-13;-500.00;;;;Transfer;To savings;;;;\n",
    )
    .as_bytes();

    let parsed = parse_statement(Path::new("wallet.csv"), csv_bytes).unwrap();
    let mut rules = default_categorization_rules();
    rules.extend(toml_rules);
    rules.extend(json_rules);

    let staged = stage_import(parsed, &ledger, "Assets:US:Chase:Checking", &rules).unwrap();
    assert_eq!(staged.rows.len(), 6);

    // Row 0: duplicate flagged, unselected by default
    assert!(matches!(
        staged.rows[0].status,
        ImportRowStatus::PossibleDuplicate {
            matched_date,
            ref matched_payee
        } if matched_date == day("2026-03-10") && matched_payee.as_deref() == Some("Starbucks")
    ));
    assert!(!staged.rows[0].selected);

    // Row 1: legitimate second same-day identical purchase stays New & selected!
    assert_eq!(staged.rows[1].status, ImportRowStatus::New);
    assert!(staged.rows[1].selected);

    // Row 2: learned from ledger payee history
    assert_eq!(staged.rows[2].suggested_account, "Expenses:Food:Bakery");
    assert_eq!(
        staged.rows[2].suggestion_source,
        SuggestionSource::LearnedFromLedger
    );

    // Row 3: high-priority TOML rule
    assert_eq!(staged.rows[3].suggested_account, "Expenses:Food:Coffee");
    assert_eq!(staged.rows[3].suggested_tags, vec!["coffee"]);

    // Row 4: default starter rulepack
    assert_eq!(
        staged.rows[4].suggested_account,
        "Expenses:Su\u{62}scriptions:Digital"
    );
    assert_eq!(staged.rows[4].suggested_tags, vec!["su\u{62}scription"]);

    // Row 5: transfer candidate
    assert_eq!(
        staged.rows[5].status,
        ImportRowStatus::TransferCandidate {
            counterpart_account: "Assets:US:Ally:HighYieldSavings".to_owned()
        }
    );
    assert_eq!(
        staged.rows[5].suggested_account,
        "Assets:US:Ally:HighYieldSavings"
    );

    // End-to-end: convert selected rows to drafts -> preview_append_batch -> commit -> reload
    let drafts = staged.to_drafts();
    assert_eq!(drafts.len(), 5);
    let preview = preview_append_batch(&ledger_path, &drafts).unwrap();
    commit_preview(&preview).unwrap();

    let reloaded = load(&ledger_path);
    assert!(
        reloaded
            .diagnostics
            .iter()
            .all(|diag| diag.severity != Severity::Error),
        "unexpected errors: {:?}",
        reloaded.diagnostics
    );
    assert_eq!(reloaded.transactions().count(), 4 + 5);
}

// ============================================================================
// 3. Attachments Tests: Metadata, Document Directives, Missing, Path-Traversal Blocking
// ============================================================================

#[test]
fn attachments_resolve_valid_missing_and_block_traversal_and_escaping_symlinks() {
    let outer = tempfile::tempdir().unwrap();
    let ledger_root = outer.path().join("vault");
    let receipts_dir = ledger_root.join("receipts");
    fs::create_dir_all(&receipts_dir).unwrap();

    // Valid files inside ledger_root
    let valid_pdf = receipts_dir.join("2026-03-15-amtrak.pdf");
    let valid_img = receipts_dir.join("coffee.jpg");
    let valid_doc = receipts_dir.join("statement.png");
    fs::write(&valid_pdf, b"%PDF-1.4").unwrap();
    fs::write(&valid_img, b"JPEG").unwrap();
    fs::write(&valid_doc, b"PNG").unwrap();

    // Secret file outside ledger_root
    let secret_outside = outer.path().join("secret.pdf");
    fs::write(&secret_outside, b"TOP SECRET").unwrap();

    // Symlink inside ledger_root pointing OUTSIDE ledger_root
    #[cfg(unix)]
    let escape_link = receipts_dir.join("escape.pdf");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&secret_outside, &escape_link).unwrap();

    // Symlink inside ledger_root pointing INSIDE ledger_root (allowed)
    #[cfg(unix)]
    let safe_link = receipts_dir.join("safe-alias.jpg");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&valid_img, &safe_link).unwrap();

    // Broken symlink pointing OUTSIDE ledger_root (must be blocked, not Missing)
    #[cfg(unix)]
    let broken_escape = receipts_dir.join("broken-escape.pdf");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outer.path().join("nonexistent-secret.pdf"), &broken_escape)
        .unwrap();

    let ledger_file = ledger_root.join("main.beancount");
    let mut ledger_content = String::from(concat!(
        "2026-01-01 open Assets:US:Chase:Checking USD\n",
        "2026-01-01 open Expenses:Transport:Transit USD\n",
        "2026-03-15 document Assets:US:Chase:Checking \"receipts/statement.png\"\n",
        "\n",
        "2026-03-15 * \"Amtrak\" \"Train ticket\"\n",
        "  receipt: \"receipts/2026-03-15-amtrak.pdf\"\n",
        "  proof: \"receipts/missing-receipt.txt\"\n",
        "  document: \"../secret.pdf\"\n",
        "  attachment-abs: \"",
    ));
    ledger_content.push_str(&secret_outside.to_string_lossy());
    ledger_content.push_str("\"\n");
    #[cfg(unix)]
    {
        ledger_content.push_str("  attachment-escape: \"receipts/escape.pdf\"\n");
        ledger_content.push_str("  attachment-safe: \"receipts/safe-alias.jpg\"\n");
        ledger_content.push_str("  attachment-broken: \"receipts/broken-escape.pdf\"\n");
    }
    ledger_content.push_str(concat!(
        "  Assets:US:Chase:Checking  -42.00 USD\n",
        "    filename: \"receipts/coffee.jpg\"\n",
        "  Expenses:Transport:Transit\n",
    ));

    fs::write(&ledger_file, &ledger_content).unwrap();
    let ledger = load(&ledger_file);
    let txn = ledger.transactions().next().unwrap();
    let docs: Vec<DocumentDirective> = ledger
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Document(doc) => Some(doc.clone()),
            _ => None,
        })
        .collect();

    let resolved = resolve_transaction_attachments(&ledger_root, txn, &docs);

    let find = |raw: &str| {
        resolved
            .iter()
            .find(|a| a.raw_path == raw)
            .unwrap_or_else(|| panic!("missing attachment ref for {raw}"))
    };

    let pdf_ref = find("receipts/2026-03-15-amtrak.pdf");
    assert_eq!(pdf_ref.kind, AttachmentKind::Pdf);
    assert_eq!(pdf_ref.status, AttachmentStatus::Found);
    assert_eq!(pdf_ref.resolved_path, fs::canonicalize(&valid_pdf).unwrap());

    let img_ref = find("receipts/coffee.jpg");
    assert_eq!(img_ref.kind, AttachmentKind::Image);
    assert_eq!(img_ref.status, AttachmentStatus::Found);
    assert_eq!(img_ref.source, "posting[0].metadata.filename");

    let doc_ref = find("receipts/statement.png");
    assert_eq!(doc_ref.kind, AttachmentKind::Image);
    assert_eq!(doc_ref.status, AttachmentStatus::Found);
    assert_eq!(doc_ref.source, "document.directive");

    let missing_ref = find("receipts/missing-receipt.txt");
    assert_eq!(missing_ref.kind, AttachmentKind::Other);
    assert_eq!(missing_ref.status, AttachmentStatus::Missing);

    let traversal_ref = find("../secret.pdf");
    assert_eq!(traversal_ref.status, AttachmentStatus::BlockedOutsideRoot);
    assert!(traversal_ref.resolved_path.as_os_str().is_empty());

    let abs_ref = find(&secret_outside.to_string_lossy());
    assert_eq!(abs_ref.status, AttachmentStatus::BlockedOutsideRoot);
    assert!(abs_ref.resolved_path.as_os_str().is_empty());

    #[cfg(unix)]
    {
        let escape_ref = find("receipts/escape.pdf");
        assert_eq!(escape_ref.status, AttachmentStatus::BlockedOutsideRoot);
        assert!(escape_ref.resolved_path.as_os_str().is_empty());

        let safe_ref = find("receipts/safe-alias.jpg");
        assert_eq!(safe_ref.status, AttachmentStatus::Found);
        assert_eq!(
            safe_ref.resolved_path,
            fs::canonicalize(&valid_img).unwrap()
        );

        let broken_ref = find("receipts/broken-escape.pdf");
        assert_eq!(broken_ref.status, AttachmentStatus::BlockedOutsideRoot);
        assert!(broken_ref.resolved_path.as_os_str().is_empty());
    }
}

#[test]
fn import_revolut_fee_staging_and_ref_metadata_dedup_and_camt_batch() {
    // Revolut with fee -> 3-posting balanced draft
    let revolut_csv = concat!(
        "Type,Product,Started Date,Completed Date,Description,Amount,Fee,Currency,State,Balance\n",
        "CARD_PAYMENT,Current,2026-03-09 10:15:00,2026-03-09 12:00:00,Starbucks,-10.00,0.50,USD,COMPLETED,489.50\n",
    );
    let parsed = parse_statement(Path::new("revolut.csv"), revolut_csv.as_bytes()).unwrap();
    let empty_ledger = openbeans_core::Ledger::default();
    let staged = stage_import(
        parsed,
        &empty_ledger,
        "Assets:International:Revolut:USD",
        &default_categorization_rules(),
    )
    .unwrap();
    let drafts = staged.to_drafts();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].postings.len(), 3);
    assert_eq!(drafts[0].postings[0].amount.as_deref(), Some("-10.50"));
    assert_eq!(drafts[0].postings[1].account, "Expenses:Financial:Fees");
    assert_eq!(drafts[0].postings[1].amount.as_deref(), Some("0.50"));
    assert_eq!(drafts[0].postings[2].account, "Expenses:Food:Dining");
    let formatted = drafts[0].validate_and_format().unwrap();
    assert!(formatted.contains("Expenses:Financial:Fees"));

    // camt.053 batch Ntry with multiple TxDtls + reference-based dedup even when narration differs
    let batch_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.04">
  <BkToCstmrStmt>
    <Stmt>
      <Acct><Id><Othr><Id>0000001234</Id></Othr></Id><Ccy>USD</Ccy></Acct>
      <Bal>
        <Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">1000.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-03-01</Dt></Dt>
      </Bal>
      <Bal>
        <Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp>
        <Amt Ccy="USD">900.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-03-31</Dt></Dt>
      </Bal>
      <Ntry>
        <Amt Ccy="USD">100.00</Amt><CdtDbtInd>DBIT</CdtDbtInd>
        <BookgDt><Dt>2026-03-15</Dt></BookgDt>
        <NtryDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>REF-BATCH-1</AcctSvcrRef></Refs>
            <Amt Ccy="USD">60.00</Amt>
            <RltdPties><Cdtr><Nm>Whole Foods Market</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Batch item 1</Ustrd></RmtInf>
          </TxDtls>
          <TxDtls>
            <Refs><AcctSvcrRef>REF-BATCH-2</AcctSvcrRef></Refs>
            <Amt Ccy="USD">40.00</Amt>
            <RltdPties><Cdtr><Nm>Amtrak</Nm></Cdtr></RltdPties>
            <RmtInf><Ustrd>Batch item 2</Ustrd></RmtInf>
          </TxDtls>
        </NtryDtls>
      </Ntry>
    </Stmt>
  </BkToCstmrStmt>
</Document>"#;

    let parsed_batch = parse_statement(Path::new("batch.xml"), batch_xml).unwrap();
    assert_eq!(parsed_batch.entries.len(), 2);
    assert_eq!(parsed_batch.balance_tied, Some(true));

    let dir = tempfile::tempdir().unwrap();
    let ledger_path = dir.path().join("ref_dedup.beancount");
    fs::write(
        &ledger_path,
        concat!(
            "2026-01-01 open Assets:US:Chase:Checking USD\n",
            "2026-01-01 open Expenses:Food:Groceries USD\n",
            "2026-03-15 * \"Edited Payee\" \"Edited Narration\"\n",
            "  acct-svcr-ref: \"REF-BATCH-1\"\n",
            "  Assets:US:Chase:Checking  -60.00 USD\n",
            "  Expenses:Food:Groceries\n",
        ),
    )
    .unwrap();
    let ledger = load(&ledger_path);
    let staged_batch = stage_import(
        parsed_batch,
        &ledger,
        "Assets:US:Chase:Checking",
        &default_categorization_rules(),
    )
    .unwrap();
    assert!(matches!(
        staged_batch.rows[0].status,
        ImportRowStatus::PossibleDuplicate { .. }
    ));
    assert!(!staged_batch.rows[0].selected);
    assert_eq!(staged_batch.rows[1].status, ImportRowStatus::New);
    assert!(staged_batch.rows[1].selected);
}

#[test]
fn attachments_block_escaping_directory_symlink_with_missing_child() {
    #[cfg(unix)]
    {
        let outer = tempfile::tempdir().unwrap();
        let ledger_root = outer.path().join("vault");
        let outside_dir = outer.path().join("outside");
        fs::create_dir_all(&ledger_root).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();

        let dir_link = ledger_root.join("linked_out");
        std::os::unix::fs::symlink(&outside_dir, &dir_link).unwrap();

        let ledger_file = ledger_root.join("main.beancount");
        fs::write(
            &ledger_file,
            concat!(
                "2026-01-01 open Assets:Cash USD\n",
                "2026-01-01 open Expenses:Misc USD\n",
                "2026-03-15 * \"Test\"\n",
                "  receipt: \"linked_out/does-not-exist.pdf\"\n",
                "  Assets:Cash  -10.00 USD\n",
                "  Expenses:Misc\n",
            ),
        )
        .unwrap();
        let ledger = load(&ledger_file);
        let txn = ledger.transactions().next().unwrap();
        let resolved = resolve_transaction_attachments(&ledger_root, txn, &[]);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].status, AttachmentStatus::BlockedOutsideRoot);
        assert!(resolved[0].resolved_path.as_os_str().is_empty());
    }
}
