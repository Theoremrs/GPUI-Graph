//! Real-input native Git walkthrough, live window verifier (`--verify-git`),
//! offscreen Metal still/video recorder (`--stills-git` / `--record-git`),
//! and reusable script for UI integration tests.

mod capture;
pub mod fixtures;
mod journey;
mod script;
pub mod timings;

use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity};

use crate::app::FleetApp;
use crate::look::typeface_is_installed;

pub use capture::capture;
#[allow(unused_imports)]
pub use journey::{Act, Beat, GitJourney, SavedCheckpoint};
#[allow(unused_imports)]
pub use script::script;

/// Play and assert the full scripted Git journey (§1, §11) in a real window starting in default
/// sample Compute, print the JSON receipt (with isolated single-input settle timings) to stdout,
/// and quit.
pub fn verify(window: AnyWindowHandle, app: Entity<FleetApp>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let pause = Duration::from_millis(90);
        cx.background_executor().timer(pause * 3).await;
        let mut journey = cx.update(|cx| GitJourney::new(app.clone(), cx));
        let mut display_frames = true;

        for beat in script() {
            for (ix, act) in beat.acts.iter().enumerate() {
                let timed_bucket = beat
                    .timed_act
                    .filter(|(idx, _)| *idx == ix)
                    .map(|(_, bucket)| bucket);
                let t0 = timed_bucket.map(|_| Instant::now());

                cx.update_window(window, |_, window, cx| journey.act(*act, window, cx))
                    .expect("the window stays open while --verify-git runs");

                let mut async_wait = 0;
                while cx.update(|cx| journey.is_busy(cx)) {
                    async_wait += 1;
                    assert!(
                        async_wait < 400,
                        "background search/load did not settle on beat {}",
                        beat.name
                    );
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                }

                if let (Some(bucket), Some(start)) = (timed_bucket, t0) {
                    cx.update_window(window, |_, window, cx| window.render_frame(cx))
                        .expect("the window stays open while --verify-git runs");
                    journey
                        .timings
                        .record(bucket, start.elapsed().as_secs_f64() * 1000.0);
                }

                // Visual pacing happens strictly outside any recorded timing span.
                cx.background_executor().timer(pause).await;
            }
            let mut waited = 0;
            while cx.update(|cx| app.read(cx).is_gliding(cx)) {
                waited += 1;
                assert!(waited < 80, "the camera arrives by itself");
                if waited > 30 {
                    display_frames = false;
                    cx.update_window(window, |_, window, cx| window.render_frame(cx))
                        .expect("the window stays open while --verify-git runs");
                }
                cx.background_executor().timer(pause / 3).await;
            }
            cx.update_window(window, |_, window, cx| journey.check(&beat, window, cx))
                .expect("the window stays open while --verify-git runs");
            eprintln!("  ok  {}", beat.name);
            cx.background_executor().timer(pause).await;
        }

        let (typeface, size) = cx
            .update_window(window, |_, window, cx| {
                (typeface_is_installed(cx), window.viewport_size())
            })
            .expect("the window stays open while --verify-git runs");
        journey
            .receipt
            .insert("ibm_plex_sans".into(), typeface.into());
        journey.receipt.insert(
            "camera_driven_by".into(),
            if display_frames {
                "the display"
            } else {
                "requested frames, because the window was not visible"
            }
            .into(),
        );
        journey.receipt.insert(
            "window".into(),
            format!("{:.0}x{:.0}", f32::from(size.width), f32::from(size.height)).into(),
        );
        journey.receipt.insert(
            "timing_methodology".into(),
            "Isolated single-act dispatch to settled live-window frame (excluding inter-act visual pacing pauses; not a substitute for --bench-git)".into(),
        );
        journey
            .receipt
            .insert("single_input_to_visible_ms".into(), journey.timings.to_json());
        println!(
            "{}",
            serde_json::to_string_pretty(&journey.receipt).expect("receipt is plain JSON")
        );
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds,
        WindowOptions, px, size,
    };

    use crate::app::{FleetApp, bind_keys};
    use crate::fixture;

    use super::fixtures::{
        COMMIT_19_FILES_KEY, SELECTION_LANDED_KEY, SELECTION_LANDED_SHORT, WINDOW_SELECTION,
    };
    use super::journey::{Act, GitJourney};
    use super::script::script;

    fn open_test_window(
        cx: &mut TestAppContext,
        (w, h): (f32, f32),
    ) -> (AnyWindowHandle, Entity<FleetApp>) {
        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(w), px(h)),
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

    fn pump_async(cx: &mut TestAppContext, window: AnyWindowHandle, journey: &GitJourney) {
        cx.run_until_parked();
        for _ in 0..200 {
            if !cx.update(|cx| journey.is_busy(cx)) {
                break;
            }
            cx.background_executor
                .advance_clock(Duration::from_millis(5));
            std::thread::yield_now();
            cx.run_until_parked();
        }
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn run_full_script(cx: &mut TestAppContext, viewport: (f32, f32)) {
        let (window, app) = open_test_window(cx, viewport);
        let mut journey = cx.update(|cx| GitJourney::new(app.clone(), cx));
        pump_async(cx, window, &journey);

        for beat in script() {
            for act in beat.acts {
                cx.update_window(window, |_, window, cx| journey.act(*act, window, cx))
                    .unwrap();
                pump_async(cx, window, &journey);
            }
            cx.update_window(window, |_, window, cx| journey.check(&beat, window, cx))
                .unwrap();
        }
    }

    #[gpui_kit::test]
    fn full_git_journey_passes_at_wide_1360x860(cx: &mut TestAppContext) {
        run_full_script(cx, (1360.0, 860.0));
    }

    #[gpui_kit::test]
    fn full_git_journey_passes_at_compact_940x640(cx: &mut TestAppContext) {
        run_full_script(cx, (940.0, 640.0));
    }

    #[gpui_kit::test]
    fn newer_user_selection_wins_over_replay_refresh(cx: &mut TestAppContext) {
        let (window, app) = open_test_window(cx, (940.0, 640.0));
        let mut journey = cx.update(|cx| GitJourney::new(app.clone(), cx));

        // Open Zed example in Git mode and jump to d3bba51 via real input.
        for act in [
            Act::PointAt("git-mode"),
            Act::Click,
            Act::ClickOrMenu {
                button: "git-example",
                menu: "git-source-menu",
                menu_button: "git-example",
            },
            Act::Press("cmd-k"),
            Act::ClearInput,
            Act::Type("d3bba51"),
            Act::Press("enter"),
        ] {
            cx.update_window(window, |_, window, cx| journey.act(act, window, cx))
                .unwrap();
            pump_async(cx, window, &journey);
        }
        cx.update(|cx| {
            assert_eq!(app.read(cx).git.location.source, WINDOW_SELECTION);
            assert_eq!(app.read(cx).git.location.key, COMMIT_19_FILES_KEY);
        });

        // Trigger Replay new HEAD, then immediately issue a newer user selection (`9bf75d5`).
        for act in [
            Act::ClickOrMenu {
                button: "git-replay",
                menu: "git-overflow",
                menu_button: "git-replay-menu",
            },
            Act::Press("cmd-k"),
            Act::ClearInput,
            Act::Type(SELECTION_LANDED_SHORT),
            Act::Press("enter"),
        ] {
            cx.update_window(window, |_, window, cx| journey.act(act, window, cx))
                .unwrap();
            pump_async(cx, window, &journey);
        }

        // The newer user selection must win cleanly after replay completes.
        cx.update(|cx| {
            let app = app.read(cx);
            assert!(app.git.example_replayed);
            assert_eq!(app.git.location.key, SELECTION_LANDED_KEY);
            assert_eq!(app.git.source().expect("selection").commits.len(), 14);
        });
    }
}
