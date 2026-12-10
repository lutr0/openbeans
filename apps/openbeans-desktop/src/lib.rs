#![forbid(unsafe_code)]

mod benchmark;
mod charts;
mod cli;
mod dataset;
mod icons;
mod inspector;
mod overlays;
mod quick_add;
mod scenes;
mod shell;
#[cfg(test)]
mod smoke;
mod state;
mod theme;
mod ui;
mod views;

use rune::{App, AppSpec, Cx, El, Key, KeyEvent, Mods, Tx, col, el, row};

use crate::{
    state::{Beans, DROP_EXTENSIONS, Workspace},
    theme::Palette,
};

pub fn run() -> anyhow::Result<()> {
    cli::run()
}

fn native_app(initial: Beans, args: Vec<String>) -> App<Beans> {
    let spec = AppSpec {
        scenes: scenes::SCENES,
        min_size: Some((840.0, 620.0)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        setup: Some(Beans::setup),
        poll: Some(Beans::poll),
        on_key: Some(on_key),
        ..AppSpec::new(
            "OpenBeans",
            (1440.0, 900.0),
            || unreachable!("app installs the opened ledger"),
            view,
        )
    };
    App::new(spec)
        .init(move || initial)
        .args(args)
        .chrome(rune::Chrome {
            full_size_content: false,
            ..rune::Chrome::DEFAULT
        })
        .on_key_capture(on_key_capture)
        .tab_visits_controls(true)
        .srgb_blend(true)
}

fn view(s: &Beans, cx: &mut Cx<Beans>) -> El {
    cx.web_focus();
    cx.press_on_return();
    let (width, height) = cx.window_size();
    let p = Palette::new(s.dark);
    cx.focus_ring(2.0, 2.0, p.blue);
    let rail = shell::rail_width(width);
    let wants_inspector = s.inspector_open;
    let dock = wants_inspector && width >= 1130.0;
    let inspector_width = 380.0;
    let content_width = (width - rail - if dock { inspector_width } else { 0.0 }).max(0.0);
    let attention = s
        .ledger_attention()
        .map(|(reason, stale)| ledger_notice(&p, reason, stale));
    let body_top = shell::HEADER_HEIGHT
        + if attention.is_some() {
            LEDGER_NOTICE_HEIGHT
        } else {
            0.0
        };
    let workspace = match s.workspace {
        Workspace::Overview => views::overview::view(s, &p, content_width),
        Workspace::Journal => views::journal::view(s, &p, content_width),
        Workspace::Accounts => views::accounts::view(s, &p, content_width),
        Workspace::Holdings => views::holdings::view(s, &p, content_width),
        Workspace::Queries => views::queries::view(s, &p, content_width),
        Workspace::Ledger => views::ledger::view(s, &p, content_width),
        Workspace::Triage => views::triage::view(s, &p, content_width),
        Workspace::Import => views::import::view(s, &p, content_width),
    };
    let body = row()
        .key("workspace-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(
            col()
                .key(format!("workspace-{}", s.workspace.slug()))
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(workspace),
        )
        .children(dock.then(|| inspector::view(s, &p, inspector_width)));
    let frame = row()
        .key("openbeans-root")
        .role("application")
        .label_static("OpenBeans")
        .w_full()
        .h_full()
        .fill(p.canvas)
        .accepts_extensions(DROP_EXTENSIONS)
        .on_drop_hover(|s: &mut Beans, active, _| s.drop_hover = active)
        .on_drop_files(|s: &mut Beans, paths, _| s.accept_drop(paths))
        .child(shell::rail(s, &p, rail))
        .child(
            col()
                .key("main-column")
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(shell::header(s, &p, width - rail))
                .children(attention)
                .child(body),
        );

    let mut layers = Vec::new();
    if wants_inspector && !dock {
        layers.push(
            el().key("drawer-backdrop")
                .absolute(0.0, body_top)
                .w_full()
                .h((height - body_top).max(0.0))
                .fill(p.rail.alpha(0.62))
                .on_press(|s: &mut Beans| s.inspector_open = false),
        );
        layers.push(
            col()
                .key("drawer-layer")
                .absolute((width - inspector_width).max(0.0), body_top)
                .w(inspector_width)
                .h((height - body_top).max(0.0))
                .child(inspector::view(s, &p, inspector_width)),
        );
    }
    if s.drop_hover {
        layers.push(
            row()
                .key("drop-indicator")
                .absolute(rail + 18.0, body_top + 7.0)
                .w((width - rail - 36.0).max(0.0))
                .h(38.0)
                .center()
                .fill(p.surface)
                .border(1.0, p.accent)
                .radius(8.0)
                .child(ui::strong(
                    "Drop to open this Beancount ledger",
                    13.0,
                    p.accent,
                )),
        );
    }
    if let Some(toast) = overlays::toast_view(s, &p, width, height) {
        layers.push(toast);
    }
    layers.extend(overlays::view(s, &p, width, height));
    layers.extend(quick_add::view(s, &p, width, height));
    if s.path_picker.is_some() {
        layers.extend(path_picker(s, &p, width));
    }
    rune_kit::root(frame, layers)
}

const LEDGER_NOTICE_HEIGHT: f32 = 48.0;

fn ledger_notice(p: &Palette, reason: &str, stale: bool) -> El {
    let heading = if stale {
        "Reload failed. Showing the last good figures"
    } else {
        "Review ledger diagnostics. Reports may be incomplete"
    };
    let action = if stale {
        ui::button(p, "copy-reload-error", "Copy error", false).on_press_tx(|s: &mut Beans, tx| {
            if let Some((reason, true)) = s.ledger_attention() {
                tx.copy(reason.to_owned());
                s.toast("Copied the reload error");
            }
        })
    } else {
        ui::button(p, "show-ledger-diagnostics", "Diagnostics", false)
            .on_press(views::ledger::show_diagnostics)
    };
    row()
        .key("ledger-attention")
        .role("status")
        .w_full()
        .h(LEDGER_NOTICE_HEIGHT)
        .px(16.0)
        .gap(9.0)
        .center_y()
        .fill(p.amber.alpha(0.13))
        .border_sides([0.0, 0.0, 1.0, 0.0], p.amber.alpha(0.26))
        .child(
            rune::icon(&icons::WARNING, 15.0)
                .color(p.amber)
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::strong(heading, 12.0, p.ink).truncate())
                .child(
                    ui::label(reason, 11.0, p.secondary)
                        .truncate()
                        .help(reason.to_owned()),
                ),
        )
        .child(action)
}

fn path_picker(s: &Beans, p: &Palette, width: f32) -> [El; 2] {
    let edit = s.path_picker.as_ref().expect("path picker is open");
    let panel = ui::card(p)
        .key("file-picker-panel")
        .w((width - 32.0).min(530.0))
        .gap(14.0)
        .child(ui::strong("Open a ledger by path", 21.0, p.ink))
        .child(
            ui::label(
                "The system file chooser is unavailable. Enter a local Beancount path.",
                13.0,
                p.secondary,
            )
            .wrap(),
        )
        .child(
            ui::field(p, "file-path", edit, "/path/to/main.beancount")
                .h(38.0)
                .on_edit(|s: &mut Beans| s.path_picker.as_mut().expect("path picker is open"))
                .on_submit(|s: &mut Beans, _| s.accept_path_picker()),
        )
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(
                    ui::button(p, "cancel-path", "Cancel", false)
                        .on_press(|s: &mut Beans| s.path_picker = None),
                )
                .child(
                    ui::button(p, "accept-path", "Open ledger", true)
                        .on_press(Beans::accept_path_picker),
                ),
        )
        .modal_tx(true, |s: &mut Beans, _| s.path_picker = None);
    [
        el().key("path-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.rail.alpha(0.72)),
        col()
            .key("path-picker-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(panel)
            .raise(),
    ]
}

fn on_key_capture(s: &mut Beans, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.path_picker.is_some() {
        if ev.key == Key::Escape && ev.mods == Mods::default() {
            s.path_picker = None;
            return true;
        }
        return false;
    }
    for chord in ['k', 'o', 'n', 't', 'e'] {
        if ev.is_command(chord)
            && !ev.mods.alt
            && !ev.mods.shift
            && !(ev.mods.cmd && ev.mods.ctrl && cfg!(target_os = "macos"))
        {
            if !tx.key_repeat() {
                match chord {
                    'k' => {
                        if s.quick_add.open {
                            quick_add::close(s, tx);
                        }
                        s.toggle_palette(tx);
                    }
                    'o' => {
                        if s.palette.open {
                            overlays::close(s, tx);
                        }
                        if s.quick_add.open {
                            quick_add::close(s, tx);
                        }
                        s.open_dialog(tx);
                    }
                    'n' => {
                        if s.palette.open {
                            overlays::close(s, tx);
                        }
                        quick_add::toggle(s, tx);
                    }
                    't' => s.dark = !s.dark,
                    'e' => s.inspector_open = !s.inspector_open,
                    _ => unreachable!(),
                }
            }
            return true;
        }
    }
    if s.quick_add.open && quick_add::key(s, ev, tx) {
        return true;
    }
    overlays::key(s, ev, tx)
}

fn on_key(s: &mut Beans, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.palette.open || s.quick_add.open || s.path_picker.is_some() || ev.mods != Mods::default() {
        return false;
    }
    if s.workspace == Workspace::Journal && views::journal::key(s, ev, tx) {
        return true;
    }
    if s.workspace == Workspace::Triage && views::triage::key(s, ev, tx) {
        return true;
    }
    if ev.key == Key::Escape && s.inspector_open {
        s.inspector_open = false;
        return true;
    }
    if tx.text_focused() {
        return false;
    }
    if let Key::Text(key) = &ev.key
        && let [digit @ b'1'..=b'8'] = key.as_bytes()
    {
        s.go(Workspace::ALL[usize::from(digit - b'1')]);
        return true;
    }
    false
}
