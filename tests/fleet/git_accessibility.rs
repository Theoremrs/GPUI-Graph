//! Targeted Git accessibility, keyboard navigation, text-input priority, and
//! in-process rendered layout/role tree evidence tests (§2, §4, §11).
//!
//! Set `GPUI_GRAPH_AX_OUT=<dir>` to write actual rendered element role metadata
//! and bounding frames from the GPUI Kit test window (`wide.json`, `compact.json`,
//! plus Details, Decisions, Search overlay/docked, and compact drawer states).

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_graph_history::navigation::{Lens, Tab, commit_key};
use gpui_kit::Role;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _};

use super::*;

const LANDED_OID: &str = "9bf75d543485f1778362fedf27faf245146da531";

fn ax_out_dir() -> Option<PathBuf> {
    std::env::var_os("GPUI_GRAPH_AX_OUT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn path_segments(el: &ElementSnapshot) -> Vec<String> {
    el.path()
        .iter()
        .map(|id| match id {
            gpui_kit::ElementId::Name(name) => name.to_string(),
            gpui_kit::ElementId::NamedInteger(name, ix) => format!("{name}:{ix}"),
            gpui_kit::ElementId::Integer(ix) => ix.to_string(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn leaf_id(el: &ElementSnapshot) -> String {
    path_segments(el).pop().unwrap_or_default()
}

fn is_interactive_role(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::Tab
            | Role::CheckBox
            | Role::RadioButton
            | Role::Link
            | Role::TextInput
            | Role::SearchInput
            | Role::ListBoxOption
            | Role::MenuItem
            | Role::ComboBox
            | Role::Switch
    )
}

/// Dump actual rendered GPUI Kit observed elements (roles, labels, states, frames)
/// and, when AccessKit is active, `Window::debug_a11y_tree_json()` to `$GPUI_GRAPH_AX_OUT/<name>`.
fn maybe_dump_window(name: &str, state_label: &str, window: &Window) {
    let Some(dir) = ax_out_dir() else {
        return;
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!(
            "git_accessibility: failed to create {}: {err}",
            dir.display()
        );
        return;
    }

    let vp = window.viewport_size();
    let elements = window.elements();
    let mut role_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut missing_role_count = 0usize;
    let mut unlabeled_interactive_count = 0usize;
    let mut visible_count = 0usize;

    let rows: Vec<serde_json::Value> = elements
        .iter()
        .map(|el| {
            let role_str = el.role().map(|r| format!("{r:?}"));
            let role_key = role_str.clone().unwrap_or_else(|| "None".to_owned());
            *role_counts.entry(role_key).or_insert(0) += 1;

            if el.visible() {
                visible_count += 1;
            }
            if el.role().is_none() {
                missing_role_count += 1;
            }
            if el.role().is_some_and(is_interactive_role)
                && el.label().map(str::trim).unwrap_or("").is_empty()
            {
                unlabeled_interactive_count += 1;
            }

            let b = el.bounds();
            let x = f32::from(b.origin.x);
            let y = f32::from(b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);

            serde_json::json!({
                "id": leaf_id(el),
                "path": path_segments(el),
                "role": role_str,
                "label": el.label(),
                "description": el.description(),
                "placeholder": el.placeholder(),
                "value": el.value(),
                "author_id": el.author_id(),
                "selected": el.selected(),
                "expanded": el.expanded(),
                "checked": el.checked(),
                "disabled": el.disabled(),
                "focused": el.try_focused().ok().flatten(),
                "visible": el.visible(),
                "bounds": {
                    "x": x,
                    "y": y,
                    "width": w,
                    "height": h,
                    "right": x + w,
                    "bottom": y + h,
                }
            })
        })
        .collect();

    let accesskit_tree: Option<serde_json::Value> = window
        .debug_a11y_tree_json()
        .and_then(|raw| serde_json::from_str(&raw).ok());

    let payload = serde_json::json!({
        "schema": "gpui-kit-window-dump-v1",
        "state": state_label,
        "viewport": {
            "width": f32::from(vp.width),
            "height": f32::from(vp.height),
            "scale_factor": window.scale_factor(),
            "rem_size": f32::from(window.rem_size()),
        },
        "a11y_active": window.is_a11y_active(),
        "accesskit_tree": accesskit_tree,
        "summary": {
            "total_elements": elements.len(),
            "visible_elements": visible_count,
            "missing_role_count": missing_role_count,
            "unlabeled_interactive_count": unlabeled_interactive_count,
            "role_counts": role_counts,
        },
        "elements": rows,
    });

    let out_path = dir.join(name);
    match serde_json::to_string_pretty(&payload) {
        Ok(json) => {
            if let Err(err) = std::fs::write(&out_path, format!("{json}\n")) {
                eprintln!(
                    "git_accessibility: failed to write {}: {err}",
                    out_path.display()
                );
            } else {
                eprintln!(
                    "git_accessibility: wrote {} ({} elements, {} visible, {} missing role)",
                    out_path.display(),
                    elements.len(),
                    visible_count,
                    missing_role_count
                );
            }
        }
        Err(err) => eprintln!("git_accessibility: failed to serialize {name}: {err}"),
    }
}

fn open_zed_example_bench(viewport: (f32, f32), cx: &mut TestAppContext) -> Bench {
    let bench = Bench::open(viewport, cx);
    bench.with(cx, |app, window, cx| {
        app.update(cx, |app, cx| app.open_example(window, cx));
        window.render_frame(cx);
    });
    cx.background_executor.run_until_parked();
    bench.rest(cx);
    bench
}

fn settle(bench: &Bench, cx: &mut TestAppContext) {
    cx.background_executor.run_until_parked();
    bench.with(cx, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
    cx.background_executor.run_until_parked();
    bench.rest(cx);
}

fn rect_overlap_ratio(a: &ElementSnapshot, b: &ElementSnapshot) -> f32 {
    let ba = a.bounds();
    let bb = b.bounds();
    let ax1 = f32::from(ba.origin.x);
    let ay1 = f32::from(ba.origin.y);
    let ax2 = ax1 + f32::from(ba.size.width);
    let ay2 = ay1 + f32::from(ba.size.height);
    let bx1 = f32::from(bb.origin.x);
    let by1 = f32::from(bb.origin.y);
    let bx2 = bx1 + f32::from(bb.size.width);
    let by2 = by1 + f32::from(bb.size.height);
    let ix = (ax2.min(bx2) - ax1.max(bx1)).max(0.0);
    let iy = (ay2.min(by2) - ay1.max(by1)).max(0.0);
    let inter = ix * iy;
    let min_area = (f32::from(ba.size.width) * f32::from(ba.size.height))
        .min(f32::from(bb.size.width) * f32::from(bb.size.height));
    if min_area <= 0.0 {
        0.0
    } else {
        inter / min_area
    }
}

fn collect_toolbar_button_overlaps(window: &Window) -> Vec<String> {
    let vp_w = f32::from(window.viewport_size().width);
    let buttons: Vec<ElementSnapshot> = window
        .elements()
        .into_iter()
        .filter(|el| {
            el.visible()
                && el.role().is_some_and(is_interactive_role)
                && f32::from(el.bounds().origin.y) < app::TOOLBAR_HEIGHT + 2.0
        })
        .collect();

    let mut issues = Vec::new();
    for btn in &buttons {
        let right = f32::from(btn.bounds().origin.x + btn.bounds().size.width);
        if right > vp_w + 1.0 {
            issues.push(format!(
                "toolbar control `{}` clips past viewport right edge ({right:.1} > {vp_w:.1})",
                leaf_id(btn)
            ));
        }
    }
    for i in 0..buttons.len() {
        for j in (i + 1)..buttons.len() {
            let ratio = rect_overlap_ratio(&buttons[i], &buttons[j]);
            if ratio > 0.15 {
                issues.push(format!(
                    "toolbar controls `{}` and `{}` overlap by {:.0}%",
                    leaf_id(&buttons[i]),
                    leaf_id(&buttons[j]),
                    ratio * 100.0
                ));
            }
        }
    }
    issues
}

#[gpui_kit::test]
fn git_accessibility_wide_roles_labels_and_geometry(cx: &mut TestAppContext) {
    let bench = open_zed_example_bench(WIDE, cx);

    // 1. Always dump baseline wide state first (Commits · History) so dumps survive any assertion failure.
    let (wide_toolbar_issues, wide_checks) = bench.with(cx, |app, window, cx| {
        let app = app.read(cx);
        assert!(!app.graph.is_folded(&app.git.location.key));
        let work = app.graph.canvas_view().read(cx).last_frame_work();
        assert!(work.nodes_drawn > 0, "History requires a rendered graph");
        maybe_dump_window("wide.json", "wide-git-commits-history", window);

        let mut failures = Vec::new();
        let search = window.find("universal-search");
        if search.label().is_none_or(|l| l.trim().is_empty() || l.trim() == "⌘K") {
            failures.push(format!(
                "universal-search has non-descriptive label {:?} (expected readable name like \"Search\")",
                search.label()
            ));
        }

        let hist_tab = window.find("git-history");
        let det_tab = window.find("git-details");
        if hist_tab.role() != Some(Role::Tab) {
            failures.push(format!(
                "git-history inside Role::TabList has role {:?}, expected Some(Role::Tab)",
                hist_tab.role()
            ));
        }
        if det_tab.role() != Some(Role::Tab) {
            failures.push(format!(
                "git-details inside Role::TabList has role {:?}, expected Some(Role::Tab)",
                det_tab.role()
            ));
        }
        if hist_tab.selected() != Some(true) || det_tab.selected() == Some(true) {
            failures.push(format!(
                "inspector tab aria_selected mismatch on History tab: git-history={:?}, git-details={:?}",
                hist_tab.selected(),
                det_tab.selected()
            ));
        }

        let hist_scroll = window.find("git-history-scroll");
        if hist_scroll.role() != Some(Role::List) {
            failures.push(format!(
                "git-history-scroll has role {:?}, expected Some(Role::List)",
                hist_scroll.role()
            ));
        }

        let canvas_nodes: Vec<ElementSnapshot> = window
            .elements()
            .into_iter()
            .filter(|el| el.visible() && leaf_id(el).starts_with("git-node-"))
            .collect();
        if canvas_nodes.is_empty() {
            failures.push("no visible `git-node-*` canvas elements rendered in wide Commits view".into());
        }
        let dropped_nodes: Vec<String> = canvas_nodes
            .iter()
            .filter(|el| el.role().is_none())
            .map(|el| format!("{} (label={:?})", leaf_id(el), el.label()))
            .collect();
        if !dropped_nodes.is_empty() {
            failures.push(format!(
                "{} visible git-node-* elements lack an AccessKit role (dropped by Div::a11y_role): {:?}",
                dropped_nodes.len(),
                &dropped_nodes[..dropped_nodes.len().min(4)]
            ));
        }

        let node_frames: Vec<ElementSnapshot> = window
            .elements()
            .into_iter()
            .filter(|el| el.visible() && leaf_id(el).starts_with("gwb-node-frame-"))
            .collect();
        let roleless_frames = node_frames.iter().filter(|el| el.role().is_none()).count();
        if roleless_frames > 0 {
            failures.push(format!(
                "{roleless_frames}/{} visible gwb-node-frame-* focus frames have role=None",
                node_frames.len()
            ));
        }

        let drawer = window.find("git-drawer");
        let canvas = window.find("git-canvas");
        let drawer_w = f32::from(drawer.bounds().size.width);
        if !(300.0..=480.0).contains(&drawer_w) {
            failures.push(format!(
                "wide git-drawer width {drawer_w:.1}px outside §2 300..=480px budget"
            ));
        }
        if rect_overlap_ratio(&canvas, &drawer) > 0.05 {
            failures.push("wide git-canvas and git-drawer overlap".into());
        }

        (collect_toolbar_button_overlaps(window), failures)
    });

    // 2. Open Details on landed commit 9bf75d5 and dump `wide-details.json`.
    bench.with(cx, |app, window, cx| {
        let key = commit_key(LANDED_OID);
        app.update(cx, |app, cx| app.select_git(&key, true, window, cx));
    });
    settle(&bench, cx);

    let details_checks = bench.with(cx, |_, window, _| {
        maybe_dump_window("wide-details.json", "wide-git-commits-details-9bf75d5", window);
        let mut failures = Vec::new();
        let files = window.find("git-files");
        if files.role() != Some(Role::Button) || files.expanded() != Some(true) {
            failures.push(format!(
                "git-files disclosure expected Role::Button & expanded=Some(true), got role={:?} expanded={:?}",
                files.role(),
                files.expanded()
            ));
        }
        if let Some(pin) = window.try_find("git-details-pin")
            && pin.checked().is_none()
        {
            failures.push("git-details-pin button missing aria_toggled state".into());
        }
        failures
    });

    // Toggle changed-files disclosure and verify expanded flips to false.
    bench.with(cx, |_, window, cx| window.click("git-files", cx));
    settle(&bench, cx);
    let collapsed_after_click = bench.with(cx, |_, window, _| window.find("git-files").expanded());

    // 3. Switch to Decisions lens and dump `wide-decisions.json`.
    bench.with(cx, |_, window, cx| window.click("git-decisions", cx));
    settle(&bench, cx);

    let decisions_checks = bench.with(cx, |_, window, _| {
        maybe_dump_window("wide-decisions.json", "wide-git-decisions-details", window);
        let mut failures = Vec::new();
        let dec_btn = window.find("git-decisions");
        if dec_btn.selected() != Some(true) && dec_btn.checked() != Some(true) {
            failures.push(format!(
                "active git-decisions toolbar control exposes neither aria_selected nor aria_toggled (selected={:?}, checked={:?})",
                dec_btn.selected(),
                dec_btn.checked()
            ));
        }
        failures
    });

    let mut all_failures = Vec::new();
    all_failures.extend(wide_toolbar_issues);
    all_failures.extend(wide_checks);
    all_failures.extend(details_checks);
    if collapsed_after_click != Some(false) {
        all_failures.push(format!(
            "git-files expanded did not flip to Some(false) after click: {collapsed_after_click:?}"
        ));
    }
    all_failures.extend(decisions_checks);

    assert!(
        all_failures.is_empty(),
        "Wide (1360x860) AX/layout findings ({}):\n- {}",
        all_failures.len(),
        all_failures.join("\n- ")
    );
}

#[gpui_kit::test]
fn git_accessibility_compact_roles_and_overlay(cx: &mut TestAppContext) {
    let bench = open_zed_example_bench(COMPACT, cx);

    // Always dump baseline compact state first.
    let (compact_toolbar_issues, compact_checks, has_toggle) = bench.with(cx, |_, window, _| {
        maybe_dump_window("compact.json", "compact-git-commits-history", window);

        let mut failures = Vec::new();
        let search = window.find("universal-search");
        if search.label().is_none_or(|l| l.trim().is_empty() || l.trim() == "⌘K") {
            failures.push(format!(
                "compact universal-search accessible label is {:?}, expected readable name (not raw \"⌘K\")",
                search.label()
            ));
        }

        let toggle = window.try_find("git-drawer-toggle");
        if let Some(ref t) = toggle
            && t.expanded().is_none()
        {
            failures.push("compact git-drawer-toggle missing aria_expanded state".into());
        }

        (
            collect_toolbar_button_overlaps(window),
            failures,
            toggle.is_some(),
        )
    });

    // Open Details and, if compact drawer is in overlay mode, toggle it open and dump.
    bench.with(cx, |app, window, cx| {
        let key = commit_key(LANDED_OID);
        app.update(cx, |app, cx| app.select_git(&key, true, window, cx));
    });
    settle(&bench, cx);

    if has_toggle {
        let drawer_visible = bench.with(cx, |_, window, _| {
            window.try_find("git-drawer").is_some_and(|d| d.visible())
        });
        if !drawer_visible {
            bench.with(cx, |_, window, cx| window.click("git-drawer-toggle", cx));
            settle(&bench, cx);
        }
    }

    let overlay_checks = bench.with(cx, |_, window, _| {
        maybe_dump_window(
            "compact-details-overlay.json",
            "compact-git-details-9bf75d5",
            window,
        );
        let mut failures = Vec::new();
        if let Some(drawer) = window.try_find("git-drawer") {
            let right = f32::from(drawer.bounds().origin.x + drawer.bounds().size.width);
            if right > COMPACT.0 + 1.0 {
                failures.push(format!(
                    "compact git-drawer overflows viewport right edge ({right:.1} > {})",
                    COMPACT.0
                ));
            }
        }
        failures
    });

    let mut all_failures = Vec::new();
    all_failures.extend(compact_toolbar_issues);
    all_failures.extend(compact_checks);
    all_failures.extend(overlay_checks);

    assert!(
        all_failures.is_empty(),
        "Compact (940x640) AX/layout findings ({}):\n- {}",
        all_failures.len(),
        all_failures.join("\n- ")
    );
}

#[gpui_kit::test]
fn git_accessibility_search_palette_roles_dock_and_escape_cascade(cx: &mut TestAppContext) {
    let bench = open_zed_example_bench(WIDE, cx);

    // Start in Details on 9bf75d5 so Escape cascade can be verified cleanly.
    bench.with(cx, |app, window, cx| {
        let key = commit_key(LANDED_OID);
        app.update(cx, |app, cx| app.select_git(&key, true, window, cx));
    });
    settle(&bench, cx);

    // Open search with real Cmd-K and type a query.
    bench.press("cmd-k", cx);
    bench.with(cx, |_, window, cx| window.input("9bf75d5", cx));
    settle(&bench, cx);

    let overlay_checks = bench.with(cx, |app, window, cx| {
        maybe_dump_window("wide-search-overlay.json", "wide-search-overlay-9bf75d5", window);
        let mut failures = Vec::new();

        if !app.read(cx).palette.visible() {
            failures.push("Cmd-K did not open Universal Search palette".into());
        }
        let panel = window.find("search-panel");
        if panel.role().is_none() {
            failures.push(
                "search-panel has role=None (expected Role::Dialog or Role::Region for focusable search container)"
                    .into(),
            );
        }
        let results = window.find("search-results");
        if results.role() != Some(Role::ListBox) {
            failures.push(format!(
                "search-results has role {:?}, expected Some(Role::ListBox)",
                results.role()
            ));
        }

        let hits: Vec<ElementSnapshot> = window
            .elements()
            .into_iter()
            .filter(|el| el.visible() && leaf_id(el).starts_with("search-hit-"))
            .collect();
        if hits.is_empty() {
            failures.push("query `9bf75d5` produced no visible `search-hit-*` rows".into());
        } else {
            if hits.iter().any(|h| h.role() != Some(Role::ListBoxOption)) {
                failures.push("one or more search-hit-* rows lack Role::ListBoxOption".into());
            }
            if !hits.iter().any(|h| h.selected() == Some(true)) {
                failures.push(
                    "highlighted search-hit-* row does not expose aria_selected=Some(true)".into(),
                );
            }
        }
        failures
    });

    // Pin search to left dock and verify geometry + toggled state.
    bench.with(cx, |_, window, cx| window.click("search-pin", cx));
    settle(&bench, cx);

    let docked_checks = bench.with(cx, |app, window, cx| {
        maybe_dump_window(
            "wide-search-docked.json",
            "wide-search-docked-9bf75d5",
            window,
        );
        let mut failures = Vec::new();
        if !app.read(cx).palette.pinned() {
            failures.push("clicking search-pin did not pin search panel".into());
        }
        if app.read(cx).palette.query(cx) != "9bf75d5" {
            failures.push(format!(
                "pinning search altered query to {:?}",
                app.read(cx).palette.query(cx)
            ));
        }
        let panel = window.find("search-panel");
        let panel_w = f32::from(panel.bounds().size.width);
        if (panel_w - 280.0).abs() > 4.0 {
            failures.push(format!(
                "docked search-panel width {panel_w:.1}px differs from §2 280px target"
            ));
        }
        let canvas_w = f32::from(window.find("git-canvas").bounds().size.width);
        if canvas_w < 520.0 {
            failures.push(format!(
                "clear canvas width {canvas_w:.1}px below §2 520px minimum with docked search"
            ));
        }
        let pin_btn = window.find("search-pin");
        if pin_btn.checked() != Some(true) {
            failures.push(format!(
                "pinned search-pin button does not expose aria_toggled=True (checked={:?})",
                pin_btn.checked()
            ));
        }
        failures
    });

    // Unpin back to transient overlay, then test Escape cascade (§4):
    // 1st Escape dismisses search without leaving Details; 2nd Escape goes Details -> History.
    bench.with(cx, |_, window, cx| window.click("search-pin", cx));
    settle(&bench, cx);
    bench.press("escape", cx);
    let after_first_esc = bench.with(cx, |app, _, cx| {
        let a = app.read(cx);
        (a.palette.visible(), a.git.location.tab)
    });
    bench.press("escape", cx);
    let after_second_esc = bench.with(cx, |app, _, cx| app.read(cx).git.location.tab);

    let mut all_failures = Vec::new();
    all_failures.extend(overlay_checks);
    all_failures.extend(docked_checks);
    if after_first_esc != (false, Tab::Details) {
        all_failures.push(format!(
            "1st Escape should close transient search while staying in Details; got visible={}, tab={:?}",
            after_first_esc.0, after_first_esc.1
        ));
    }
    if after_second_esc != Tab::History {
        all_failures.push(format!(
            "2nd Escape in Details should switch to Tab::History; got {after_second_esc:?}"
        ));
    }

    assert!(
        all_failures.is_empty(),
        "Search palette AX/dock/Escape findings ({}):\n- {}",
        all_failures.len(),
        all_failures.join("\n- ")
    );
}

#[gpui_kit::test]
fn git_accessibility_keyboard_shortcuts_and_compare_input_priority(cx: &mut TestAppContext) {
    let bench = open_zed_example_bench(WIDE, cx);

    let mut failures = Vec::new();

    // Open Details on 9bf75d5, then verify lens/tab shortcuts & Back/Forward.
    bench.with(cx, |app, window, cx| {
        let key = commit_key(LANDED_OID);
        app.update(cx, |app, cx| app.select_git(&key, true, window, cx));
    });
    settle(&bench, cx);

    // Open Details two-revision compare input and type characters containing bare shortcut keys
    // (`d`, `g`, `h`, `i` — notably hex digit `d` in `d5b6a7f`!).
    bench.with(cx, |_, window, cx| window.click("git-compare-toggle", cx));
    settle(&bench, cx);

    bench.with(cx, |_, window, cx| {
        if let Some(cmp_input) = window.try_find("git-compare-base") {
            if cmp_input.label().is_none() && cmp_input.placeholder().is_none() {
                failures.push(
                    "git-compare-base Input exposes neither accessible label nor placeholder"
                        .into(),
                );
            }
            window.click("git-compare-base", cx);
        } else {
            failures.push(
                "git-compare-base Input did not appear after clicking git-compare-toggle".into(),
            );
        }
    });
    settle(&bench, cx);

    // Dispatch individual keystrokes for `d`, `g`, `h`, `i` so GPUI keymap bindings fire if not guarded.
    for key in ["d", "5", "b", "6", "a", "7", "f", "g", "h", "i"] {
        bench.press(key, cx);
    }

    let (lens_after_typing, tab_after_typing) = bench.with(cx, |app, _, cx| {
        let loc = &app.read(cx).git.location;
        (loc.lens, loc.tab)
    });

    if lens_after_typing != Lens::Commits {
        failures.push(format!(
            "typing 'd'/'g' inside Details git-compare-base hijacked lens to {lens_after_typing:?} (expected Lens::Commits)"
        ));
    }
    if tab_after_typing != Tab::Details {
        failures.push(format!(
            "typing 'h'/'i' inside Details git-compare-base hijacked tab to {tab_after_typing:?} (expected Tab::Details)"
        ));
    }

    assert!(
        failures.is_empty(),
        "Keyboard & text-input priority findings ({}):\n- {}",
        failures.len(),
        failures.join("\n- ")
    );
}

#[gpui_kit::test]
fn git_accessibility_overflow_menu_states_and_replay_control(cx: &mut TestAppContext) {
    let bench = open_zed_example_bench(WIDE, cx);

    bench.with(cx, |_, window, cx| window.click("git-overflow", cx));
    settle(&bench, cx);

    let mut failures = bench.with(cx, |app, window, cx| {
        maybe_dump_window("wide-overflow-menu.json", "wide-git-overflow-menu", window);
        let mut issues = Vec::new();
        let replayed = app.read(cx).git.example_replayed;

        let trigger = window.find("git-overflow");
        if trigger.expanded() != Some(true) {
            issues.push(format!(
                "open git-overflow trigger has expanded={:?}, expected Some(true)",
                trigger.expanded()
            ));
        }

        let popover = window.find("git-popover-panel");
        if popover.role().is_none() {
            issues.push("git-popover-panel has role=None (expected Role::Menu or Role::Dialog)".into());
        }

        // Pre-replay, overflow menu must offer Replay (`git-replay-menu`), not Reset (`git-reset-menu`).
        if !replayed {
            let pop_bounds = popover.bounds();
            let in_popover = |id: &'static str| {
                window.find_all(id).into_iter().any(|el| {
                    el.visible()
                        && f32::from(el.bounds().origin.y) >= f32::from(pop_bounds.origin.y) - 1.0
                })
            };
            if !in_popover("git-replay-menu") {
                issues.push(
                    "pre-replay overflow menu is missing `git-replay-menu` (Replay new HEAD)".into(),
                );
            }
            if in_popover("git-reset-menu") {
                issues.push(
                    "pre-replay overflow menu erroneously shows `git-reset-menu` (Reset example) before replay"
                        .into(),
                );
            }
        }

        issues
    });

    // Escape must dismiss the popover.
    bench.press("escape", cx);
    let still_open = bench.with(cx, |_, window, _| {
        window.try_find("git-popover-panel").is_some()
    });
    if still_open {
        failures.push("Escape did not dismiss git-popover-panel".into());
    }

    assert!(
        failures.is_empty(),
        "Overflow menu AX/state findings ({}):\n- {}",
        failures.len(),
        failures.join("\n- ")
    );
}
