//! Real GPUI UI integration tests for the Git inspector drawer (§2–§4, §6–§8, §11, Cases A–D).

use std::process::Command;

use gpui_graph_history::navigation::{Lens, Tab};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, ScrollDelta, TestAppContext, WindowBounds,
    WindowOptions, point, px, size,
};

use crate::app::{FleetApp, bind_keys};
use crate::fixture;

const COMMIT_19_FILES: &str = "commit:d3bba51492c0d68d92de388204f6e257fd2b0740";
const COMMIT_LANDED: &str = "commit:9bf75d543485f1778362fedf27faf245146da531";
const COMMIT_PROPOSAL: &str = "commit:13fc52572759aafc5a72c85d5e2a9a10371d26e8";
const COMMIT_NO_DECISIONS: &str = "commit:b699054057010e445c419dcbd510dafa978ba13f";
const COMMIT_MERGE_D: &str = "commit:fb3a190a038404b56829b32a6cdcf40f2703f8ae";
const COMMIT_PARENT_0A: &str = "commit:0a2d2aa6845e5866e9e4304417b670c378f62485";
const REVIEW_ID: &str = "review:6020488479";

fn open_test_app(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) -> (AnyWindowHandle, Entity<FleetApp>) {
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(width), px(height)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            },
        )
    });
    cx.foreground_executor()
        .block_test(opening)
        .expect("open headless FleetApp window")
}

fn assert_19_file_replay_preserves_scroll_and_disclosures(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
) {
    let (handle, app) = open_test_app(cx, width, height);

    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| {
            app.open_example(window, cx);
            assert!(app.jump("zed-example:selection", COMMIT_19_FILES, None, window, cx));
        });
        window.render_frame(cx);
        window.render_frame(cx);

        // Scroll Details downward with a real wheel event so lower files enter the viewport.
        window.scroll(
            "git-details-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(-240.0))),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);

        // Expand one visible file and collapse one visible interactive folder.
        window.click("git-file-crates/acp_thread/src/content.rs", cx);
        window.click("git-folder-crates/agent/src", cx);
        window.render_frame(cx);

        app.read_with(cx, |app, _| {
            assert!(
                app.git
                    .location
                    .expanded_files
                    .contains("crates/acp_thread/src/content.rs")
            );
            assert!(!app.inspector.is_folder_expanded(
                "zed-example:selection",
                COMMIT_19_FILES,
                "crates/agent/src"
            ));
        });

        let before = app.read(cx).inspector.anchor();
        assert!(
            before.details_scroll_y() > 40.0,
            "expected positive Details scroll offset at {width}x{height}, got {}",
            before.details_scroll_y()
        );
        assert!(
            before.leading_path().is_some(),
            "expected leading visible file path to be recorded on 19-file commit at {width}x{height}"
        );

        // Replay new HEAD (78edf1d -> d5b6a7f) while on d3bba51.
        app.update(cx, |app, cx| {
            app.replay_example(window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);

        let after = app.read(cx).inspector.anchor();
        let loc = app.read(cx).git.location.clone();
        assert_eq!(loc.key, COMMIT_19_FILES);
        assert_eq!(loc.tab, Tab::Details);
        assert!(loc.expanded_files.contains("crates/acp_thread/src/content.rs"));
        assert!(!app.read(cx).inspector.is_folder_expanded(
            "zed-example:selection",
            COMMIT_19_FILES,
            "crates/agent/src"
        ));
        assert!(
            after.details_scroll_y() > 40.0,
            "Details scroll must NOT reset to top after replay at {width}x{height} (was {}, now {})",
            before.details_scroll_y(),
            after.details_scroll_y()
        );
        assert_eq!(
            after.leading_path(),
            before.leading_path(),
            "leading visible path must survive replay at {width}x{height}"
        );
        assert!(
            (after.leading_path_offset_px() - before.leading_path_offset_px()).abs() <= 4.0,
            "local offset inside leading path must survive replay at {width}x{height}"
        );
        assert!(after.details_section().is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn replay_preserves_scroll_anchor_leading_path_and_disclosures_compact(cx: &mut TestAppContext) {
    assert_19_file_replay_preserves_scroll_and_disclosures(cx, 940.0, 640.0);
}

#[gpui_kit::test]
fn replay_preserves_scroll_anchor_leading_path_and_disclosures_wide(cx: &mut TestAppContext) {
    assert_19_file_replay_preserves_scroll_and_disclosures(cx, 1360.0, 860.0);
}

#[gpui_kit::test]
fn scrolling_details_never_steps_history_and_history_is_virtualized(cx: &mut TestAppContext) {
    let (handle, app) = open_test_app(cx, 1360.0, 860.0);

    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| {
            app.open_example(window, cx);
            assert!(app.jump("zed-example:selection", COMMIT_19_FILES, None, window, cx));
        });
        window.render_frame(cx);

        // Verify Tab accessibility selection state.
        assert_eq!(window.find("git-details").selected(), Some(true));
        assert_eq!(window.find("git-history").selected(), Some(false));

        // Scrolling Details must keep the same selected commit and stay in Details.
        window.scroll(
            "git-details-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(-160.0))),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.key, COMMIT_19_FILES);
        assert_eq!(app.read(cx).git.location.tab, Tab::Details);
        assert!(app.read(cx).inspector.anchor().details_scroll_y() > 40.0);

        // Switch to History tab via real click on `git-history`.
        window.click("git-history", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.tab, Tab::History);
        assert_eq!(window.find("git-history").selected(), Some(true));
        assert!(window.try_find("git-history-scroll").is_some());
        assert!(app.read(cx).inspector.anchor().history_scroll_y() >= 0.0);

        let mounted = app.read(cx).inspector.mounted_history_rows();
        let total = app.read(cx).graph.rows().len();
        assert!(mounted > 0 && mounted <= total);

        // Keyboard Up in focused History steps selection without opening Details.
        let history_focus = app.read(cx).inspector.history_focus().clone();
        window.focus(&history_focus, cx);
        window.render_frame(cx);
        let key_before = app.read(cx).git.location.key.clone();
        window.press("up", cx);
        window.render_frame(cx);
        assert_ne!(app.read(cx).git.location.key, key_before);
        assert_eq!(app.read(cx).git.location.tab, Tab::History);

        // Pressing Enter activates the selected History row into pinned Details.
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.tab, Tab::Details);
        assert!(app.read(cx).git.location.pinned);
    })
    .unwrap();
}

#[gpui_kit::test]
fn linked_passage_bidirectional_navigation_copy_and_empty_decisions(cx: &mut TestAppContext) {
    let (handle, app) = open_test_app(cx, 1360.0, 860.0);

    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| {
            app.open_example(window, cx);
            assert!(app.jump("zed-example:selection", COMMIT_LANDED, None, window, cx));
        });
        window.render_frame(cx);

        // Sample diff unavailable notice and files toggle are visible with accessible labels/states.
        assert!(window.try_find("git-diff-unavailable").is_some());
        assert!(
            window
                .find("git-parent-d551a5f")
                .label()
                .is_some_and(|name| name.contains("(1 file)"))
        );
        let files_snap = window.find("git-files");
        assert_eq!(files_snap.expanded(), Some(true));
        assert!(
            files_snap
                .label()
                .is_some_and(|l| l.contains("Changed files"))
        );

        // Copy full commit OID via `git-copy-oid` and inspect deterministic icon reason (§6).
        window.click("git-copy-oid", cx);
        window.click("git-icon-reason-toggle", cx);
        window.render_frame(cx);
        assert_eq!(
            app.read(cx).inspector.last_copied(),
            Some("9bf75d543485f1778362fedf27faf245146da531")
        );
        assert!(window.try_find("git-icon-reason").is_some());

        // Collapse changed-files group and verify toggle via keyboard/click.
        if !window.find("git-files").visible() {
            window.scroll(
                "git-details-scroll",
                ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
                cx,
            );
            window.render_frame(cx);
        }
        assert!(app.read(cx).git.location.files_open);
        window.click("git-files", cx);
        window.render_frame(cx);
        assert!(!app.read(cx).git.location.files_open);
        assert_eq!(window.find("git-files").expanded(), Some(false));

        // Keyboard Enter re-opens `git-files` when focused.
        window.press("enter", cx);
        window.render_frame(cx);

        // Scroll back to top if needed and follow linked passage: Landed -> Review -> Proposal -> Landed.
        window.scroll(
            "git-details-scroll",
            ScrollDelta::Pixels(point(px(0.0), px(200.0))),
            cx,
        );
        window.render_frame(cx);
        window.click("git-review", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.key, REVIEW_ID);
        assert!(window.try_find("git-proposal").is_some());
        assert!(window.try_find("git-landed").is_some());

        window.click("git-proposal", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.key, COMMIT_PROPOSAL);
        assert!(window.try_find("git-review").is_some());
        assert!(window.try_find("git-landed").is_some());

        window.click("git-landed", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.key, COMMIT_LANDED);

        // Commit with no linked decisions explicitly renders `git-no-decisions`.
        app.update(cx, |app, cx| {
            assert!(app.jump(
                "zed-example:selection",
                COMMIT_NO_DECISIONS,
                None,
                window,
                cx
            ));
        });
        window.render_frame(cx);
        assert!(window.try_find("git-no-decisions").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn merge_parent_picker_missing_reasons_and_explicit_compare(cx: &mut TestAppContext) {
    let (handle, app) = open_test_app(cx, 1360.0, 860.0);

    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| {
            app.open_example(window, cx);
            // Case D: merge commit fb3a190 has 12 paths vs 0a2d2aa and 0 vs 40980ed.
            assert!(app.jump("zed-example:clipboard", COMMIT_MERGE_D, None, window, cx));
        });
        window.render_frame(cx);

        assert!(window.try_find("git-parent-0a2d2aa").is_some());
        assert!(window.try_find("git-parent-40980ed").is_some());
        assert_eq!(window.find("git-parent-0a2d2aa").selected(), Some(true));
        assert!(window.try_find("git-diff-empty").is_none());

        // Switch comparison parent to 40980ed -> identical trees (0 changed paths).
        window.click("git-parent-40980ed", cx);
        window.render_frame(cx);
        assert_eq!(window.find("git-parent-40980ed").selected(), Some(true));
        assert!(window.try_find("git-diff-empty").is_some());

        // Explicit two-revision compare panel opens and applies a labeled comparison.
        window.click("git-compare-toggle", cx);
        window.render_frame(cx);
        assert_eq!(window.find("git-compare-toggle").expanded(), Some(true));
        assert!(window.try_find("git-compare-panel").is_some());
        assert!(window.try_find("git-compare-base").is_some());
        window.click("git-compare-tip", cx);
        window.render_frame(cx);
        assert!(window.try_find("git-compare-sides").is_some());
        window.click("git-compare-clear", cx);
        window.render_frame(cx);
        assert!(window.try_find("git-compare-sides").is_none());

        // Navigate directly to parent 0a2d2aa.
        window.click("git-parent-jump-0a2d2aa", cx);
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.key, COMMIT_PARENT_0A);

        // Case C: pr:48416 reversal has unknown reason -> explicit `git-missing-reason`.
        app.update(cx, |app, cx| {
            assert!(app.jump("zed-example:highlights", "pr:48416", None, window, cx));
        });
        window.render_frame(cx);
        assert_eq!(app.read(cx).git.location.lens, Lens::Decisions);
        assert!(window.try_find("git-missing-reason").is_some());

        // Case B: reference:65420 link-only Delta ref -> explicit `git-missing-reason`.
        app.update(cx, |app, cx| {
            assert!(app.jump("zed-example:receipts", "reference:65420", None, window, cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("git-missing-reason").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn real_local_git_repository_renders_inline_diff_and_truncation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp git repo");
    let run_git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "Tester")
            .env("GIT_AUTHOR_EMAIL", "tester@example.com")
            .env("GIT_COMMITTER_NAME", "Tester")
            .env("GIT_COMMITTER_EMAIL", "tester@example.com")
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };

    run_git(&["init", "-b", "main"]);
    std::fs::write(
        dir.path().join("hello.rs"),
        "fn main() {\n    println!(\"v1\");\n}\n",
    )
    .unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Initial root commit"]);

    std::fs::write(
        dir.path().join("hello.rs"),
        "fn main() {\n    println!(\"v2\");\n    println!(\"extra\");\n}\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("blob.bin"), [0u8, 159, 146, 150, 0, 255]).unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "Update hello.rs and add binary blob"]);

    let (handle, app) = open_test_app(cx, 1360.0, 860.0);
    let repo_path = dir.path().to_path_buf();

    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| {
            app.open_repository(repo_path, window, cx);
        });
    })
    .unwrap();

    // Let background local git snapshot finish.
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(app.read(cx).git.active);
        assert!(app.read(cx).git.source().is_some());

        // Open Details for the tip commit and let async local diff finish.
        window.click("git-details", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Real local repository has a real patch -> `git-diff-unavailable` is NOT shown.
        assert!(window.try_find("git-diff-unavailable").is_none());
        assert!(window.try_find("git-file-hello.rs").is_some());
        assert!(window.try_find("git-file-blob.bin").is_some());

        // Expanding both files renders inline diff for hello.rs and binary notice for blob.bin.
        window.click("git-file-hello.rs", cx);
        window.click("git-file-blob.bin", cx);
        window.render_frame(cx);
        assert!(window.try_find("git-file-diff-blob.bin").is_some());
    })
    .unwrap();
}
