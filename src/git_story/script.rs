//! Complete scripted Git journey (§1, §4, §5, §11).
//!
//! Keyboard-first throughout, using real pointer clicks for toolbar/drawer buttons and real wheel
//! scrolling for the meaningful 19-file scroll preservation proof.

use gpui_graph_canvas::GraphCanvasHost as _;
use gpui_graph_history::navigation::{Lens, Tab};
use gpui_kit::px;
use gpui_kit::test::TestWindowExt as _;

use crate::fixture::MINI;
use crate::host::Subject;

use super::fixtures::{
    CLIPBOARD_MERGE_KEY, CLIPBOARD_MERGE_SHORT, CLIPBOARD_PARENT_1, CLIPBOARD_PARENT_1_PATHS,
    CLIPBOARD_PARENT_2, CLIPBOARD_PARENT_2_PATHS, COMMIT_19_FILES_EXPAND_PATH, COMMIT_19_FILES_KEY,
    COMMIT_19_FILES_SHORT, COMMIT_NO_DECISIONS_KEY, COMMIT_NO_DECISIONS_SHORT,
    COMPUTE_BUILD_MINI_KEY, COMPUTE_BUILD_SERVER_KEY, GIT_GRAPH_PATH_KEY, HIGHLIGHTS_RELAND_KEY,
    ISSUE_61299, PASSAGE_SELECTED_SHA, PR_61666, PR_67263, RECEIPTS_GAP_KEY, REVIEW_6020488479,
    SELECTION_LANDED_KEY, SELECTION_LANDED_SHORT, SELECTION_PROPOSAL_2_KEY, SELECTION_TIP_AFTER,
    SELECTION_TIP_AFTER_SHORT, SELECTION_TIP_BEFORE, WINDOW_CLIPBOARD, WINDOW_HIGHLIGHTS,
    WINDOW_RECEIPTS, WINDOW_SELECTION, assert_clipboard_snapshot, assert_highlights_snapshot,
    assert_receipts_snapshot, assert_selection_snapshot, is_window,
};
use super::journey::{Act, Beat, GitJourney};
use super::timings::{verify_collapsed_refresh, verify_scroll_preservation};

const FILE_ROW_19_ID: &str = "git-file-crates/acp_thread/src/acp_thread.rs";
const PARENT_1_BTN_ID: &str = "git-parent-0a2d2aa";
const PARENT_2_BTN_ID: &str = "git-parent-40980ed";

pub fn script() -> Vec<Beat> {
    vec![
        // 1. Default startup in sample Compute
        Beat {
            name: "01-start-compute",
            line: "Start in Compute.",
            detail: "Git and universal search share the single toolbar.",
            acts: &[],
            still: Some("01-start-compute.png"),
            hold: 1.8,
            timed_act: None,
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(!app.git.active, "starts in default sample Compute");
                assert!(window.find("fleet-origin").bounds().size.width > px(80.0));
                window.find("git-mode").bounds();
                window.find("universal-search").bounds();
            },
        },
        // 2. Register offline Zed example (pre-replay: 13 commits, d5b6a7f withheld)
        Beat {
            name: "02-open-zed-example",
            line: "Register the offline Zed example.",
            detail: "Before replay, 13 commits are active and d5b6a7f stays withheld.",
            acts: &[
                Act::PointAt("git-mode"),
                Act::Click,
                Act::ClickOrMenu {
                    button: "git-example",
                    menu: "git-source-menu",
                    menu_button: "git-example",
                },
            ],
            still: Some("02-zed-example-pre-replay.png"),
            hold: 2.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(app.git.active, "Git mode active");
                assert!(app.git.example_loaded, "Zed example registered");
                assert!(!app.git.example_replayed, "starts before replay");
                assert!(
                    app.git.sources.len() >= 4,
                    "all four Zed example windows registered, got {}",
                    app.git.sources.len()
                );
                let snap = app.git.source().expect("active selection snapshot");
                assert_selection_snapshot(snap, false);
            },
        },
        // 3a. Adverse pre-replay check: d5b6a7f must NOT be searchable before replay
        Beat {
            name: "03a-withheld-before-replay",
            line: "",
            detail: "",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(SELECTION_TIP_AFTER_SHORT),
            ],
            still: None,
            hold: 0.0,
            timed_act: None, // first cold search warms indexes
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(
                    app.palette.visible(),
                    "palette open while checking withheld tip"
                );
                assert_eq!(app.palette.query(cx), SELECTION_TIP_AFTER_SHORT);
                let withheld_key = format!("commit:{SELECTION_TIP_AFTER}");
                assert!(
                    !app.palette.hit_keys().iter().any(|k| k == &withheld_key),
                    "d5b6a7f must be withheld from search before replay"
                );
                assert!(
                    window.try_find("search-empty").is_some(),
                    "pre-replay search for d5b6a7f should show empty state"
                );
            },
        },
        // 3b. Escape closes transient search without side effects
        Beat {
            name: "03b-escape-closes-withheld",
            line: "",
            detail: "",
            acts: &[Act::Press("escape")],
            still: None,
            hold: 0.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(!app.palette.visible(), "Escape closed transient palette");
            },
        },
        // 4. §1 step 1: Return to Compute -> Cmd-K -> 9bf75d5 -> Return -> lands in Git Details
        Beat {
            name: "04-compute-cmdk-9bf75d5",
            line: "Search 9bf75d5 from Compute.",
            detail: "⌘K lands on the shipped commit with one parent, d551a5f.",
            acts: &[
                Act::PointAt("compute-mode"),
                Act::Click,
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(SELECTION_LANDED_SHORT),
                Act::Press("enter"),
            ],
            still: Some("03-search-landed-9bf75d5.png"),
            hold: 3.0,
            timed_act: Some((4, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(app.git.active, "search jumped from Compute into Git");
                assert!(!app.palette.visible(), "transient palette closed on jump");
                assert!(is_window(&app.git.location.source, WINDOW_SELECTION));
                assert_eq!(app.git.location.key, SELECTION_LANDED_KEY);
                assert_eq!(app.git.location.lens, Lens::Commits);
                assert_eq!(app.git.location.tab, Tab::Details);
                assert!(app.git.location.pinned, "explicit activation pins Details");
                assert!(
                    app.graph.mounted() > 0,
                    "Git canvas materialized visible nodes"
                );
                assert!(
                    app.graph.has_visible_node(SELECTION_LANDED_KEY, cx),
                    "landed commit 9bf75d5 must be materialized on the Git canvas"
                );
                assert!(
                    window.try_find("git-drawer").is_some(),
                    "Git Details drawer is visible"
                );
                assert!(
                    window.try_find("git-diff-unavailable").is_some(),
                    "sample commit must show honest diff-unavailable state"
                );
            },
        },
        // 5. §1 step 3: Linked passage -> Read review -> review:6020488479
        Beat {
            name: "05-linked-read-review",
            line: "Follow the linked review.",
            detail: "smitbarmase on #63322: keep scroll and expanded folders across refreshes.",
            acts: &[
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: "git-review",
                },
                Act::PointAt("git-review"),
                Act::Click,
            ],
            still: Some("04-linked-review.png"),
            hold: 3.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.key, REVIEW_6020488479);
                assert_eq!(app.git.location.tab, Tab::Details);
                let snap = app.git.source().expect("selection snapshot");
                let review = snap.record(REVIEW_6020488479).expect("review record");
                assert_eq!(review.author.as_deref(), Some("smitbarmase"));
                assert_eq!(review.passage.as_deref(), Some(PASSAGE_SELECTED_SHA));
            },
        },
        // 6. §1 step 3: Inspect proposal change -> commit 13fc525
        Beat {
            name: "06-linked-proposal-change",
            line: "Inspect the proposal change.",
            detail: "Jump to 13fc525 on the proposal branch.",
            acts: &[
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: "git-proposal",
                },
                Act::PointAt("git-proposal"),
                Act::Click,
            ],
            still: Some("05-proposal-13fc525.png"),
            hold: 2.4,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.key, SELECTION_PROPOSAL_2_KEY);
                assert_eq!(app.git.location.tab, Tab::Details);
            },
        },
        // 7a. §1 step 3 + §7: Back twice (`cmd-[`) from 13fc525 -> review -> 9bf75d5
        Beat {
            name: "07a-back-twice-to-landed",
            line: "Return to the shipped code.",
            detail: "⌘[ walks back cleanly through the linked passage.",
            acts: &[Act::Press("cmd-["), Act::Press("cmd-[")],
            still: Some("06-returned-9bf75d5.png"),
            hold: 2.2,
            timed_act: Some((1, "warm_back_restore")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(
                    app.git.location.key, SELECTION_LANDED_KEY,
                    "Back twice from 13fc525 -> review:6020488479 -> 9bf75d5"
                );
                assert_eq!(app.git.location.tab, Tab::Details);
                assert!(
                    app.forward_len() >= 2,
                    "Forward stack remembers jumped steps"
                );
            },
        },
        // 7b. Verify Forward (`cmd-]`) and bidirectional `git-landed` link button
        Beat {
            name: "07b-forward-and-git-landed",
            line: "",
            detail: "",
            acts: &[
                Act::Press("cmd-]"),
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: "git-landed",
                },
                Act::PointAt("git-landed"),
                Act::Click,
            ],
            still: None,
            hold: 0.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(
                    app.git.location.key, SELECTION_LANDED_KEY,
                    "git-landed returns directly from review to shipped commit 9bf75d5"
                );
                assert_eq!(app.git.location.tab, Tab::Details);
            },
        },
        // 8a. §1 step 4: Decisions lens (`d`) + inspect #61299
        Beat {
            name: "08a-decisions-issue-61299",
            line: "Switch to Decisions.",
            detail: "Issue #61299 links three proposals with distinct non-technical outcomes.",
            acts: &[
                Act::Press("d"),
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type("#61299"),
                Act::Press("enter"),
            ],
            still: Some("07-decisions-61299.png"),
            hold: 2.6,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.lens, Lens::Decisions);
                assert_eq!(app.git.location.key, ISSUE_61299);
                assert_eq!(app.git.location.tab, Tab::Details);
                let snap = app.git.source().expect("selection snapshot");
                assert_selection_snapshot(snap, false);
            },
        },
        // 8b. §1 step 4: Inspect closed alternative #61666 (closed after inactivity, no technical verdict)
        Beat {
            name: "08b-closure-pr-61666",
            line: "Distinguish closed alternative #61666.",
            detail: "Closed after inactivity with no technical verdict recorded.",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type("#61666"),
                Act::Press("enter"),
            ],
            still: None,
            hold: 2.0,
            timed_act: Some((2, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.lens, Lens::Decisions);
                assert_eq!(app.git.location.key, PR_61666);
                assert_eq!(app.git.location.tab, Tab::Details);
                let snap = app.git.source().expect("selection snapshot");
                let pr = snap.record(PR_61666).expect("pr:61666");
                assert_eq!(pr.status, "closed");
                assert!(pr.summary.to_lowercase().contains("inactivity"));
                assert!(
                    window.try_find("git-proposal-gap").is_some(),
                    "closed proposal #61666 without a landed commit must explain the gap"
                );
            },
        },
        // 8c. §1 step 4: Inspect closed alternative #67263 (closed because #63322 was ready)
        Beat {
            name: "08c-closure-pr-67263",
            line: "Distinguish closed alternative #67263.",
            detail: "Closed because #63322 was already ready to land, not technical inferiority.",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type("#67263"),
                Act::Press("enter"),
            ],
            still: None,
            hold: 2.0,
            timed_act: Some((2, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.lens, Lens::Decisions);
                assert_eq!(app.git.location.key, PR_67263);
                assert_eq!(app.git.location.tab, Tab::Details);
                let snap = app.git.source().expect("selection snapshot");
                let pr = snap.record(PR_67263).expect("pr:67263");
                assert_eq!(pr.status, "closed");
                assert!(pr.summary.contains("#63322"));
                assert!(
                    window.try_find("git-proposal-gap").is_some(),
                    "closed proposal #67263 without a landed commit must explain the gap"
                );
            },
        },
        // 9a. §11 meaningful 19-file scroll preservation: jump to d3bba51, expand a file
        Beat {
            name: "09a-open-19file-commit",
            line: "Open 19-file commit d3bba51.",
            detail: "Expand a file row before scrolling Details deep into the file list.",
            acts: &[
                Act::Press("g"),
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(COMMIT_19_FILES_SHORT),
                Act::Press("enter"),
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: FILE_ROW_19_ID,
                },
                Act::PointAt(FILE_ROW_19_ID),
                Act::Click,
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let snap_state = journey.capture_refresh_snapshot(cx);
                assert_eq!(snap_state.key, COMMIT_19_FILES_KEY);
                assert!(snap_state.is_details_tab);
                assert!(
                    snap_state
                        .expanded_files
                        .contains(COMMIT_19_FILES_EXPAND_PATH),
                    "expected {COMMIT_19_FILES_EXPAND_PATH} to be expanded, got {:?}",
                    snap_state.expanded_files
                );
                journey.saved_checkpoint = Some(journey.capture_checkpoint(cx));
            },
        },
        // 9b. Wheel scroll deep into 19-file Details; prove nonempty leading path, non-header
        //     section, nonzero scroll, and zero propagation to History/canvas
        Beat {
            name: "09b-scroll-19file-details",
            line: "Scroll deep into 19-file Details.",
            detail: "Details scrolls past the header without stepping History or panning the canvas.",
            acts: &[Act::Scroll {
                id: "git-details-scroll",
                dx: 0.0,
                dy: -545.0,
            }],
            still: Some("08-19file-before-replay.png"),
            hold: 2.2,
            timed_act: None,
            check: |journey, _window, cx| {
                let pre_scroll_cam = journey
                    .saved_checkpoint
                    .as_ref()
                    .expect("camera before Details scroll")
                    .camera;
                let now_cam = journey.app.read(cx).graph.camera(cx);
                assert!(
                    (now_cam.zoom - pre_scroll_cam.zoom).abs() < 1e-3
                        && (now_cam.pan_x - pre_scroll_cam.pan_x).abs() < 1.0
                        && (now_cam.pan_y - pre_scroll_cam.pan_y).abs() < 1.0,
                    "scrolling Details must never propagate to the graph canvas: {pre_scroll_cam:?} -> {now_cam:?}"
                );
                let snap_state = journey.capture_refresh_snapshot(cx);
                assert_eq!(
                    snap_state.key, COMMIT_19_FILES_KEY,
                    "Details scroll must never advance History"
                );
                assert!(
                    snap_state.details_scroll_y > 100.0,
                    "Details scroll must advance well past the top (>100px), got {:.1}px",
                    snap_state.details_scroll_y
                );
                assert!(
                    snap_state
                        .details_section
                        .as_deref()
                        .is_some_and(|s| !s.is_empty() && s != "header"),
                    "Details scroll must move past the header into the file list, got {:?}",
                    snap_state.details_section
                );
                assert!(
                    snap_state
                        .leading_path
                        .as_deref()
                        .is_some_and(|p| !p.is_empty()),
                    "must record an actual nonempty leading visible file path, got {:?}",
                    snap_state.leading_path
                );
                journey.saved_refresh = Some(snap_state);
            },
        },
        // 10. §11 meaningful 19-file scroll preservation: Replay new HEAD (78edf1d -> d5b6a7f)
        Beat {
            name: "10-replay-preserves-19file-scroll",
            line: "Replay new HEAD.",
            detail: "Tip advances to d5b6a7f while d3bba51 keeps its leading path, offset and expanded file.",
            acts: &[Act::ClickOrMenu {
                button: "git-replay",
                menu: "git-overflow",
                menu_button: "git-replay-menu",
            }],
            still: Some("09-19file-after-replay.png"),
            hold: 3.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let before = journey
                    .saved_refresh
                    .as_ref()
                    .expect("pre-replay 19-file snapshot captured");
                let after = journey.capture_refresh_snapshot(cx);
                verify_scroll_preservation(before, &after, 2.5)
                    .unwrap_or_else(|e| panic!("19-file scroll preservation failed: {e}"));
                let app = journey.app.read(cx);
                assert!(app.git.example_replayed);
                let snap = app.git.source().expect("replayed selection snapshot");
                assert_selection_snapshot(snap, true);
            },
        },
        // 11. Reset example -> 9bf75d5 -> collapse git-files (§1 step 5)
        Beat {
            name: "11-reset-and-collapse-9bf75d5",
            line: "Reset example and collapse changed files on 9bf75d5.",
            detail: "Prepare §1 refresh check with changed files collapsed.",
            acts: &[
                Act::ClickOrMenu {
                    button: "git-reset",
                    menu: "git-overflow",
                    menu_button: "git-reset-menu",
                },
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(SELECTION_LANDED_SHORT),
                Act::Press("enter"),
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: "git-files",
                },
                Act::PointAt("git-files"),
                Act::Click,
            ],
            still: None,
            hold: 1.4,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let before = journey.capture_refresh_snapshot(cx);
                assert_eq!(before.tip, SELECTION_TIP_BEFORE);
                assert_eq!(before.key, SELECTION_LANDED_KEY);
                assert!(
                    !before.files_open,
                    "clicking git-files must collapse the changed-files group"
                );
                journey.saved_collapsed = Some(before);
            },
        },
        // 12a. Replay new HEAD on 9bf75d5 with files collapsed (§1 step 5)
        Beat {
            name: "12a-replay-9bf75d5-collapsed",
            line: "9bf75d5 survives replay with files collapsed.",
            detail: "Tip advances to d5b6a7f; selection and collapsed files survive; d5b6a7f stays outside decisions.",
            acts: &[Act::ClickOrMenu {
                button: "git-replay",
                menu: "git-overflow",
                menu_button: "git-replay-menu",
            }],
            still: Some("10-9bf75d5-after-replay.png"),
            hold: 2.4,
            timed_act: None,
            check: |journey, _window, cx| {
                let before = journey
                    .saved_collapsed
                    .as_ref()
                    .expect("pre-replay collapsed snapshot");
                let after = journey.capture_refresh_snapshot(cx);
                verify_collapsed_refresh(before, &after)
                    .unwrap_or_else(|e| panic!("9bf75d5 replay failed: {e}"));
                let snap = journey
                    .app
                    .read(cx)
                    .git
                    .source()
                    .expect("replayed selection");
                assert_selection_snapshot(snap, true);
            },
        },
        // 12b. Verify both tabs (History and Details) remain coherent after replay (§11 Test A)
        Beat {
            name: "12b-verify-both-tabs-after-replay",
            line: "",
            detail: "",
            acts: &[Act::Press("h"), Act::Press("i")],
            still: None,
            hold: 0.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.key, SELECTION_LANDED_KEY);
                assert_eq!(app.git.location.tab, Tab::Details);
                assert!(
                    !app.git.location.files_open,
                    "collapsed changed-files disclosure survives History <-> Details round-trip"
                );
            },
        },
        // 13. History tab (`h`) + keyboard step (`down`) stays in History without opening Details
        Beat {
            name: "13-history-keyboard-step",
            line: "Step History with the keyboard.",
            detail: "H opens History; stepping moves graph selection without opening Details.",
            acts: &[Act::Press("h"), Act::Press("down")],
            still: Some("11-history-step.png"),
            hold: 2.0,
            timed_act: Some((1, "warm_history_step")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(
                    app.git.location.tab,
                    Tab::History,
                    "History stays open on step"
                );
                assert_ne!(
                    app.git.location.key, SELECTION_LANDED_KEY,
                    "down arrow stepped to a neighboring row in History"
                );
            },
        },
        // 14. Adverse case: commit with no linked decisions in Decisions lens (§3)
        Beat {
            name: "14-adverse-no-decisions",
            line: "Honest empty Decisions state.",
            detail: "A commit without evidence keeps its anchor instead of jumping silently.",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(COMMIT_NO_DECISIONS_SHORT),
                Act::Press("enter"),
                Act::Press("d"),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((2, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert_eq!(app.git.location.lens, Lens::Decisions);
                assert_eq!(
                    app.git.location.key, COMMIT_NO_DECISIONS_KEY,
                    "Decisions must keep the selected commit anchor when it has no evidence"
                );
                assert!(
                    window.try_find("git-no-decisions").is_some(),
                    "must render explicit no-linked-decisions notice"
                );
            },
        },
        // 15. Pin search palette (`cmd-k` + `search-pin`) & verify wide docked vs compact overlay
        Beat {
            name: "15-pin-search-palette",
            line: "Pin universal search.",
            detail: "Wide windows dock a 280 px left panel; compact windows overlay safely.",
            acts: &[
                Act::Press("g"),
                Act::Press("cmd-k"),
                Act::PointAt("search-pin"),
                Act::Click,
            ],
            still: Some("12-palette-pinned.png"),
            hold: 2.2,
            timed_act: None,
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(app.palette.visible(), "pinned palette stays visible");
                assert!(app.palette.pinned(), "palette is pinned");
                let panel = window.find("search-panel").bounds();
                assert!(panel.size.width > px(180.0));
                if !GitJourney::is_compact(window) {
                    let canvas = window.find("git-canvas").bounds();
                    assert!(
                        canvas.size.width >= px(520.0),
                        "wide docked layout must keep >= 520px clear canvas, got {:?}",
                        canvas.size.width
                    );
                }
            },
        },
        // 16. Case B (Receipts): `type:commit 0943bcb` unfolds 37-commit gap; pinned stays open
        Beat {
            name: "16-case-b-receipts-unfold",
            line: "Jump inside a 37-commit gap.",
            detail: "type:commit 0943bcb unfolds Receipts while keeping the pinned panel open.",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type("type:commit 0943bcb"),
                Act::Press("enter"),
            ],
            still: Some("13-receipts-unfolded.png"),
            hold: 2.6,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(
                    app.palette.visible() && app.palette.pinned(),
                    "pinned search must remain open after jump"
                );
                assert!(is_window(&app.git.location.source, WINDOW_RECEIPTS));
                assert_eq!(app.git.location.key, RECEIPTS_GAP_KEY);
                assert!(
                    !app.graph.is_folded(RECEIPTS_GAP_KEY),
                    "target 0943bcb must be unfolded out of the 37-commit gap"
                );
                assert!(
                    app.graph.has_visible_node(RECEIPTS_GAP_KEY, cx),
                    "unfolded 0943bcb must be materialized on the Receipts canvas"
                );
                assert_receipts_snapshot(app.git.source().expect("receipts snapshot"));
            },
        },
        // 17. Case C (Highlights): `path:crates/multi_buffer 0dd09b6` -> reversal relanding
        Beat {
            name: "17-case-c-highlights-reland",
            line: "Trace reversal and relanding.",
            detail: "path:crates/multi_buffer 0dd09b6 lands on #48433.",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type("path:crates/multi_buffer 0dd09b6"),
                Act::Press("enter"),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(is_window(&app.git.location.source, WINDOW_HIGHLIGHTS));
                assert_eq!(app.git.location.key, HIGHLIGHTS_RELAND_KEY);
                assert_highlights_snapshot(app.git.source().expect("highlights snapshot"));
            },
        },
        // 18. Case D (Clipboard): `fb3a190` merge with 12 paths vs parent 1 and 0 paths vs parent 2
        Beat {
            name: "18-case-d-clipboard-merge",
            line: "Compare a merge against both parents.",
            detail: "fb3a190 changes 12 files against 0a2d2aa and 0 against 40980ed.",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type(CLIPBOARD_MERGE_SHORT),
                Act::Press("enter"),
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: PARENT_2_BTN_ID,
                },
                Act::PointAt(PARENT_2_BTN_ID),
                Act::Click,
            ],
            still: Some("14-merge-parent-compare.png"),
            hold: 2.6,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(is_window(&app.git.location.source, WINDOW_CLIPBOARD));
                assert_eq!(app.git.location.key, CLIPBOARD_MERGE_KEY);
                let snap = app.git.source().expect("clipboard snapshot");
                assert_clipboard_snapshot(snap);
                let selected_parent = app
                    .git
                    .location
                    .parent
                    .as_deref()
                    .expect("second parent selected");
                assert!(
                    selected_parent.starts_with(CLIPBOARD_PARENT_2),
                    "expected parent {CLIPBOARD_PARENT_2}, got {selected_parent}"
                );
                let cmp = app
                    .git
                    .comparison
                    .as_deref()
                    .expect("active parent comparison");
                assert_eq!(
                    cmp.paths.len(),
                    CLIPBOARD_PARENT_2_PATHS,
                    "comparing fb3a190 against 40980ed must show 0 changed paths"
                );
                assert!(
                    window.try_find("git-diff-empty").is_some(),
                    "identical trees against 40980ed must display the empty-diff state"
                );
            },
        },
        // 19. Switch back to parent 1 (0a2d2aa -> 12 paths)
        Beat {
            name: "19-case-d-parent-one",
            line: "",
            detail: "",
            acts: &[
                Act::RevealIn {
                    container: "git-details-scroll",
                    target: PARENT_1_BTN_ID,
                },
                Act::PointAt(PARENT_1_BTN_ID),
                Act::Click,
            ],
            still: None,
            hold: 0.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                let selected_parent = app
                    .git
                    .location
                    .parent
                    .as_deref()
                    .expect("first parent selected");
                assert!(selected_parent.starts_with(CLIPBOARD_PARENT_1));
                let cmp = app
                    .git
                    .comparison
                    .as_deref()
                    .expect("first parent comparison");
                assert_eq!(cmp.paths.len(), CLIPBOARD_PARENT_1_PATHS);
            },
        },
        // 20. §5 phrase query: `"expanded folders"` -> review:6020488479
        //     Using `cmd-k` here works in both wide docked mode and compact mode (where clicking
        //     the right drawer dismissed the compact overlay while preserving `pinned == true`).
        Beat {
            name: "20-search-phrase-expanded-folders",
            line: "",
            detail: "",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type("\"expanded folders\""),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((2, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(
                    app.palette.pinned(),
                    "pinned preference must be preserved in both wide and compact layouts"
                );
                let hits = app.palette.hit_keys();
                assert!(
                    hits.iter().any(|k| k == REVIEW_6020488479),
                    "\"expanded folders\" must include {REVIEW_6020488479}, got {hits:?}"
                );
            },
        },
        // 21. §5 path query: `git_graph.rs`
        Beat {
            name: "21-search-path-git-graph",
            line: "",
            detail: "",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type("git_graph.rs"),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let hits = journey.app.read(cx).palette.hit_keys();
                assert!(
                    hits.iter().any(|k| k == GIT_GRAPH_PATH_KEY),
                    "git_graph.rs must include {GIT_GRAPH_PATH_KEY}, got {hits:?}"
                );
            },
        },
        // 22. Adverse ambiguous search: `Search engine` requires explicit disambiguation
        Beat {
            name: "22-adverse-ambiguous-search-engine",
            line: "Ambiguous search requires an explicit choice.",
            detail: "Search engine lists both machines and refuses to auto-jump on Return.",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type("Search engine"),
                Act::Press("enter"),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                let hits = app.palette.hit_keys();
                assert!(
                    hits.iter().any(|k| k == COMPUTE_BUILD_MINI_KEY)
                        && hits.iter().any(|k| k == COMPUTE_BUILD_SERVER_KEY),
                    "Search engine must offer both sample builds, got {hits:?}"
                );
                assert!(
                    app.palette.is_ambiguous(),
                    "Search engine must be marked ambiguous before explicit row selection"
                );
                assert!(
                    window.try_find("search-ambiguous").is_some(),
                    "ambiguity prompt must be visible for Search engine"
                );
                assert!(
                    app.git.active,
                    "Return on unresolved ambiguous query must NOT jump away from Git"
                );
                assert_eq!(
                    app.git.location.key, CLIPBOARD_MERGE_KEY,
                    "ambiguous Return must leave Git location untouched"
                );
            },
        },
        // 23. Adverse empty search + unpin preserves query
        Beat {
            name: "23-adverse-empty-and-unpin",
            line: "",
            detail: "",
            acts: &[
                Act::PointAt("search-input"),
                Act::Click,
                Act::ClearInput,
                Act::Type("zzzzmissingrecord"),
                Act::Press("enter"),
                Act::PointAt("search-pin"),
                Act::Click,
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, window, cx| {
                let app = journey.app.read(cx);
                assert!(
                    app.palette.hit_keys().is_empty(),
                    "0 hits for zzzzmissingrecord"
                );
                assert!(
                    window.try_find("search-empty").is_some(),
                    "empty search state must be shown"
                );
                assert!(!app.palette.pinned(), "search unpinned");
                assert_eq!(
                    app.palette.query(cx),
                    "zzzzmissingrecord",
                    "unpinning must preserve the query"
                );
                assert_eq!(
                    app.git.location.key, CLIPBOARD_MERGE_KEY,
                    "Return on empty search must leave current location intact"
                );
            },
        },
        // 24. Escape cancels transient search, then return to 9bf75d5 to checkpoint before Mac mini
        Beat {
            name: "24-escape-and-checkpoint-9bf75d5",
            line: "",
            detail: "",
            acts: &[
                Act::Press("escape"),
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type(SELECTION_LANDED_SHORT),
                Act::Press("enter"),
            ],
            still: None,
            hold: 0.0,
            timed_act: Some((3, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(app.git.active);
                assert!(!app.palette.visible());
                assert_eq!(app.git.location.key, SELECTION_LANDED_KEY);
                journey.saved_checkpoint = Some(journey.capture_checkpoint(cx));
            },
        },
        // 25. §1 step 6: Search "Mac mini" -> lands in Compute without dispatching a job
        Beat {
            name: "25-cross-feature-mac-mini",
            line: "Search Mac mini across features.",
            detail: "Lands in Compute with zero jobs started and no implied link to Zed.",
            acts: &[
                Act::Press("cmd-k"),
                Act::ClearInput,
                Act::Type("Mac mini"),
                Act::Press("enter"),
            ],
            still: Some("15-compute-mac-mini.png"),
            hold: 2.6,
            timed_act: Some((2, "warm_search_type")),
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(!app.git.active, "switched to Compute");
                assert!(!app.palette.visible(), "transient palette closed");
                let host = app.host().read(cx);
                let mini_placement = host
                    .placement_of(Subject::Machine(MINI.into()))
                    .expect("Mac mini placement");
                assert_eq!(
                    host.selected_placement_id(cx).as_ref(),
                    Some(mini_placement),
                    "Mac mini must be selected in Compute"
                );
            },
        },
        // 26. §1 step 6: Back (`cmd-[`) restores exact Git location, camera, and scroll anchor
        Beat {
            name: "26-back-restores-git-intact",
            line: "Go Back to Git.",
            detail: "⌘[ restores 9bf75d5, Details, camera and scroll position intact.",
            acts: &[Act::Press("cmd-[")],
            still: Some("16-back-to-git-intact.png"),
            hold: 2.8,
            timed_act: Some((0, "warm_back_restore")),
            check: |journey, _window, cx| {
                let saved = journey
                    .saved_checkpoint
                    .as_ref()
                    .expect("saved Git checkpoint");
                let now = journey.capture_checkpoint(cx);
                let app = journey.app.read(cx);
                assert!(app.git.active, "Back returned to Git");
                assert_eq!(now.location.source, saved.location.source);
                assert_eq!(now.location.key, saved.location.key);
                assert_eq!(now.location.lens, saved.location.lens);
                assert_eq!(now.location.tab, saved.location.tab);
                assert_eq!(now.location.files_open, saved.location.files_open);
                assert!(
                    (now.camera.zoom - saved.camera.zoom).abs() < 0.02
                        && (now.camera.pan_x - saved.camera.pan_x).abs() < 2.0
                        && (now.camera.pan_y - saved.camera.pan_y).abs() < 2.0,
                    "camera must restore intact: saved {:?}, now {:?}",
                    saved.camera,
                    now.camera
                );
                assert!(
                    (now.details_scroll_y - saved.details_scroll_y).abs() <= 2.0,
                    "Details scroll anchor must restore intact"
                );
                assert!(
                    (now.history_scroll_y - saved.history_scroll_y).abs() <= 2.0,
                    "History scroll anchor must restore intact"
                );
                if saved.leading_path.is_some() {
                    assert_eq!(
                        now.leading_path, saved.leading_path,
                        "leading path must restore intact"
                    );
                }
            },
        },
        // 27. Zoom out (`cmd--`), fit (`cmd-0`), and Escape Details -> History cascade
        Beat {
            name: "27-zoom-and-escape-cascade",
            line: "Zoom out to overview, fit, and Escape to History.",
            detail: "Selection stays anchored through zoom and Escape returns Details to History.",
            acts: &[
                Act::Press("cmd--"),
                Act::Press("cmd--"),
                Act::Press("cmd-0"),
                Act::Press("escape"),
            ],
            still: Some("17-overview-escape-history.png"),
            hold: 2.0,
            timed_act: None,
            check: |journey, _window, cx| {
                let app = journey.app.read(cx);
                assert!(app.git.active);
                assert_eq!(app.git.location.key, SELECTION_LANDED_KEY);
                assert_eq!(
                    app.git.location.tab,
                    Tab::History,
                    "Escape in Git Details must transition to History"
                );
            },
        },
    ]
}
