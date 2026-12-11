use std::{
    fs,
    sync::{Arc, mpsc},
    time::Duration,
};

use openbeans_core::import::ImportRowStatus;
use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::*;
use crate::{
    dataset::{DEMO_CHECKING, Dataset},
    state::Period,
};

fn click(rt: &mut Runtime<Beans>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing target {key}"));
    click_at(rt, x, y);
}

fn click_at(rt: &mut Runtime<Beans>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn every_scene_renders_at_desktop_and_compact_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let path = openbeans_core::generate_demo(dir.path()).unwrap();
    for (size, dark) in [((1440.0, 900.0), true), ((1024.0, 768.0), false)] {
        let mut rt = Runtime::new(
            Beans::new(Dataset::load(&path).unwrap(), dark, false),
            view,
            size,
            Env::new(dark, 1.0),
        );
        rt.frame(0.0);
        assert_eq!(
            rt.state.conversion_currencies(),
            ["USD", "EUR", "GBP", "CAD"]
        );
        let modifier = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        for key in ["K", "O"] {
            let expected = format!("{modifier}+{key}");
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| el.text.as_deref() == Some(expected.as_str())),
                "missing platform shortcut {expected} at {size:?}"
            );
        }
        if dark {
            click(&mut rt, "cf-b-0");
            assert_eq!(rt.state.workspace, Workspace::Journal);
            assert_eq!(
                rt.state.journal.filter.date_from.unwrap().to_string(),
                "2026-01-01"
            );
            assert_eq!(
                rt.state.journal.filter.date_to.unwrap().to_string(),
                "2026-01-31"
            );
            rt.update(|s, tx| {
                s.set_period(Period::All);
                s.go(Workspace::Overview);
                tx.instant();
            });
            rt.frame(0.0);
            click(&mut rt, "cashflow-older");
            assert_eq!(rt.state.overview.cf_page, 1);
            click(&mut rt, "cf-b-0");
            assert_eq!(rt.state.workspace, Workspace::Journal);
            assert!(rt.state.journal.filter.date_to.unwrap() < "2024-01-01".parse().unwrap());
        }
        for &(name, scene) in scenes::SCENES {
            rt.update(|s, tx| {
                s.inspector_open = false;
                s.palette = Default::default();
                s.set_period(Period::Ytd);
                s.go(Workspace::Overview);
                scene(s);
                tx.instant();
            });
            rt.frame(1.0 / 60.0);
            rt.settle_all();
            let pane = format!("workspace-{}", rt.state.workspace.slug());
            assert!(
                rt.find(&pane).is_some(),
                "missing {pane} in {name} at {size:?}"
            );
            match name {
                "journal-all" => {
                    assert_eq!(rt.state.data.ledger.counts.transaction, 24_087);
                    assert!(
                        rt.elements().len() < 1500,
                        "journal mounted too many rows at {size:?}"
                    );
                    rt.update(|_, tx| {
                        tx.scroll_into_view("journal-txn-1");
                        tx.instant();
                    });
                    rt.frame(1.0 / 60.0);
                    rt.settle_all();
                    assert!(
                        rt.find("journal-txn-1").is_some(),
                        "oldest transaction was not mounted after a virtual scroll"
                    );
                }
                "journal-inspector" => {
                    assert!(rt.state.inspector.as_ref().is_some_and(|txn| {
                        !txn.span.raw_text.is_empty()
                            && txn.postings.len() >= 3
                            && !txn.tags.is_empty()
                    }));
                    assert!(rt.elements().iter().any(|el| {
                        el.text
                            .as_deref()
                            .is_some_and(|text| text.contains(".beancount:"))
                    }));
                }
                "holdings" => {
                    assert!(rt.elements().iter().any(|el| {
                        el.text
                            .as_deref()
                            .is_some_and(|text| text.starts_with("VTI / USD · "))
                    }));
                }
                "palette" => {
                    assert!(rt.state.palette.open);
                    assert!(rt.elements().iter().any(|el| {
                        el.text
                            .as_deref()
                            .is_some_and(|text| text.contains("Trader Joe's"))
                    }));
                }
                "import" => {
                    let staged = rt.state.import.staged.as_ref().unwrap();
                    assert_eq!(staged.account, DEMO_CHECKING);
                    assert!(staged.balance_tied, "{:?}", staged.warnings);
                    let opening = staged.opening_balance.as_ref().unwrap();
                    let closing = staged.closing_balance.as_ref().unwrap();
                    assert_eq!(opening.amount.commodity, "USD");
                    assert_eq!(opening.amount.number, "12450.00".parse().unwrap());
                    assert_eq!(closing.amount.commodity, "USD");
                    assert_eq!(closing.amount.number, "11221.90".parse().unwrap());
                    assert!(rt.elements().iter().any(|el| {
                        el.text.as_deref() == Some("12,450.00 USD → 11,221.90 USD")
                    }));
                    let statuses: Vec<_> = staged
                        .rows
                        .iter()
                        .map(|row| (&row.status, row.selected))
                        .collect();
                    assert!(
                        matches!(
                            statuses.as_slice(),
                            [
                                (ImportRowStatus::PossibleDuplicate { matched_payee: Some(payee), .. }, false),
                                (ImportRowStatus::New, true),
                                (ImportRowStatus::New, true),
                                (ImportRowStatus::New, true),
                                (ImportRowStatus::TransferCandidate { counterpart_account }, true),
                                (ImportRowStatus::New, true),
                            ] if payee == "Trader Joe's"
                                && counterpart_account == "Assets:US:Ally:HighYieldSavings"
                        ),
                        "{statuses:?}"
                    );
                }
                _ => {}
            }
        }
    }
}

#[test]
fn journal_account_cells_navigate_without_opening_the_inspector() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.bean");
    fs::write(
        &path,
        r#"option "operating_currency" "USD"
2025-01-01 open Assets:US:Checking USD
2025-01-01 open Expenses:US:Groceries USD
2025-01-02 * "Grocery run"
  Assets:US:Checking  -24.50 USD
  Expenses:US:Groceries  24.50 USD
"#,
    )
    .unwrap();
    let mut state = Beans::new(Dataset::load(&path).unwrap(), true, false);
    state.go(Workspace::Journal);
    state.set_period(Period::All);
    let mut rt = Runtime::new(state, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);

    for account in ["Expenses:US:Groceries", "Assets:US:Checking"] {
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|el| !el.exiting && el.text.as_deref() == Some("Grocery run"))
            .expect("visible transaction narration")
            .rect;
        click_at(&mut rt, x + w / 2.0, y + h / 2.0);
        assert!(rt.state.inspector_open);
        assert_eq!(
            rt.state.inspector.as_ref().unwrap().narration,
            "Grocery run"
        );
        click(&mut rt, "inspector-close");
        assert!(!rt.state.inspector_open);
        rt.settle_all();

        let label = format!("Open account {account}");
        let [x, y, w, h] = rt
            .elements()
            .into_iter()
            .find(|el| !el.exiting && el.role == "button" && el.label.as_deref() == Some(&label))
            .unwrap_or_else(|| panic!("missing account cell for {account}"))
            .rect;
        click_at(&mut rt, x + w / 2.0, y + h / 2.0);
        assert_eq!(
            rt.state.journal.filter.account_prefix.as_deref(),
            Some(account)
        );
        assert!(!rt.state.inspector_open);
        rt.settle_all();
        assert!(rt.find("account-mini-dashboard").is_some());
    }
}

#[test]
fn native_dialog_drop_and_include_reload_keep_a_coherent_generation() {
    let dir = tempfile::tempdir().unwrap();
    let initial = dir.path().join("initial.beancount");
    let chosen = dir.path().join("chosen.bean");
    let dropped = dir.path().join("dropped.beancount");
    let parts = dir.path().join("parts");
    fs::create_dir(&parts).unwrap();
    fs::write(&initial, "2025-01-01 open Assets:Initial USD\n").unwrap();
    fs::write(&chosen, "2025-01-01 open Assets:Chosen USD\n").unwrap();
    fs::write(
        &dropped,
        "include \"parts/*.bean\"\n2025-01-01 open Assets:Drop USD\n",
    )
    .unwrap();
    fs::write(
        parts.join("one.bean"),
        "2025-01-01 open Equity:Opening USD\n",
    )
    .unwrap();

    let mut state = Beans::new(Dataset::load(&initial).unwrap(), true, true);
    let (wake, awakened) = mpsc::channel();
    state.setup(Arc::new(move || {
        let _ = wake.send(());
    }));
    let mut rt = Runtime::new(state, view, (1024.0, 768.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.update(|s, tx| {
        s.inspector_open = true;
        let key = KeyEvent {
            key: Key::Command('o'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert!(on_key_capture(s, &key, tx));
    });
    rt.frame(0.0);
    assert!(
        rt.file_dialog().is_some(),
        "Cmd+O did not request a Rune native file chooser"
    );
    rt.resolve_file_dialog(Some(chosen.clone())).unwrap();
    rt.frame(0.0);
    let apply = |rt: &mut Runtime<Beans>| {
        awakened
            .recv_timeout(Duration::from_secs(4))
            .expect("ledger worker did not wake UI");
        rt.update(|s, tx| assert!(s.poll(0.0, tx)));
        rt.frame(0.0);
    };
    apply(&mut rt);
    assert_eq!(rt.state.data.root, chosen);
    assert!(!rt.state.inspector_open);

    rt.drop_files(vec![dropped.clone()], Some((420.0, 240.0)));
    rt.frame(0.0);
    apply(&mut rt);
    assert_eq!(rt.state.data.root, dropped);
    assert_eq!(rt.state.data.revision, 2);
    rt.update(|s, _| {
        s.set_period(Period::All);
        s.journal_account("Assets:Drop".into());
    });
    let included = parts.join("two.bean");
    let good = "2025-01-02 * \"Transfer\"\n  Assets:Drop  25 USD\n  Equity:Opening\n";
    fs::write(&included, good).unwrap();
    apply(&mut rt);
    assert_eq!(rt.state.data.revision, 3);
    assert_eq!(rt.state.data.ledger.counts.transaction, 1);
    assert_eq!(rt.state.workspace, Workspace::Journal);
    assert_eq!(rt.state.period, Period::All);
    assert_eq!(
        rt.state.journal.filter.account_prefix.as_deref(),
        Some("Assets:Drop")
    );
    assert!(
        rt.state
            .toast_message()
            .unwrap()
            .starts_with("Reloaded 3 entries")
    );

    fs::write(&included, "2025-01-02 * \"Broken transfer\"\n  Assets:Drop  25 / 0 USD\n  Equity:Opening 1 USD\n  Equity:Opening\n").unwrap();
    apply(&mut rt);
    assert_eq!(rt.state.data.revision, 3);
    let detail = rt
        .state
        .data
        .store
        .get_transaction_detail(1)
        .unwrap()
        .value
        .unwrap();
    assert_eq!(detail.narration, "Transfer");
    assert_eq!(
        detail.postings[0].running_balance,
        Some(openbeans_core::Decimal::from(25))
    );
    assert!(
        rt.state
            .ledger_attention()
            .is_some_and(|(reason, stale)| stale && reason.contains("two.bean"))
    );
    assert!(rt.find("ledger-attention").is_some());
    rt.update(|s, tx| {
        assert!(s.poll(10.0, tx));
    });
    rt.frame(0.0);
    assert!(rt.state.toast_message().is_none());
    assert!(
        rt.find("ledger-attention").is_some(),
        "stale state must outlive its toast"
    );

    // Restore exactly the last-good bytes. The failed generation must clear even
    // though the original ledger's hashes match the restored source.
    fs::write(&included, good).unwrap();
    apply(&mut rt);
    assert_eq!(rt.state.data.revision, 4);
    assert!(rt.state.ledger_attention().is_none());
    assert!(rt.find("ledger-attention").is_none());
}

#[test]
fn unsupported_ledger_features_are_visible_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unsupported.bean");
    fs::write(
        &path,
        concat!(
            "plugin \"missing.openbeans.test_plugin\"\n",
            "option \"name_assets\" \"Actifs\"\n",
            "2026-01-01 open Actifs:Cash USD\n",
        ),
    )
    .unwrap();
    let mut rt = Runtime::new(
        Beans::new(Dataset::load(&path).unwrap(), true, false),
        view,
        (1024.0, 768.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    assert!(
        rt.state
            .ledger_attention()
            .is_some_and(|(reason, stale)| !stale && reason.contains("name_assets"))
    );
    assert!(rt.find("ledger-attention").is_some());
    click(&mut rt, "show-ledger-diagnostics");
    assert_eq!(rt.state.workspace, Workspace::Ledger);
    assert!(rt.elements().iter().any(|el| {
        el.text
            .as_deref()
            .is_some_and(|text| text.contains("missing.openbeans.test_plugin"))
    }));
}
