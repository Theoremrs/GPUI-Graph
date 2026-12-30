//! The cards in the fleet: the queue, an agent's run, a build, and what History shows of each.
//! Machines are drawings of themselves, in [`crate::machine`].

use gpui_graph::{PortKey, SemanticDetailLevel};
use gpui_graph_canvas::{
    CanvasPalette, HostNodeRenderArgs, NodeSheet, NodeTone, SheetHeader, socket,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rems,
};

use crate::builds::{BuildState, Hold};
use crate::host::{FleetHost, Subject, View};
use crate::look::{machine_icon, plate, strained};
use crate::settings;
use crate::shelf::BUILD_HEIGHT;
use crate::telemetry::{Origin, Run, RunState, Strain, ago, gb, held};

pub const QUEUE_WIDTH: f32 = 196.0;
pub const RUN_WIDTH: f32 = 232.0;
/// Heights before the cards are measured.
pub const QUEUE_HEIGHT: f32 = 148.5;
/// The queue card with every job on it, as it is measured.
pub const fn queue_height(jobs: usize) -> f32 {
    92.0 + 43.0 * jobs as f32
}
/// The first preview leaves the first waiting job, halfway down its row below the header.
pub const NEXT_JOB_PORT: f32 = 28.0 + 43.0 * 0.5;
pub const RUN_HEIGHT: f32 = 40.0;

/// Buttons keep a size that can be hit. Below this zoom that is taller than the smallest card, which
/// would push its neighbours away, and Return still opens the card.
const ROOM_FOR_BUTTONS: f32 = 0.62;
pub const CARD_RADIUS: f32 = 0.375;
const SMALL: f32 = 0.6875;

impl FleetHost {
    pub fn card(
        &self,
        args: &HostNodeRenderArgs<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(Subject::Machine(id)) = self.subject(&args.placement.placement_id)
            && self.history().is_none()
        {
            return Some(self.machine_node(self.fleet.machine(&id)?, args, window, cx));
        }
        if let Some(Subject::Build(..)) = self.subject(&args.placement.placement_id) {
            return self.build_card(args, cx);
        }
        if self.history().is_some() || args.detail_level == SemanticDetailLevel::CompactSummary {
            return self.summary_card(args, cx);
        }
        let subject = self.subject(&args.placement.placement_id)?;
        let card = match &subject {
            Subject::Queue => self.queue_card(args, cx),
            Subject::Run(id) => self.run_card(self.fleet.run(id)?, args, cx),
            Subject::Machine(_) | Subject::Build(..) => return None,
        };
        let recedes = self.recedes(subject);
        Some(
            div()
                .w_full()
                .when(recedes, |card| card.opacity(0.4))
                .child(card)
                .into_any_element(),
        )
    }

    /// Keep the same footprint and measured sockets across semantic zoom.
    /// Text grows relative to the drawing as secondary details drop away.
    fn summary_card(
        &self,
        args: &HostNodeRenderArgs<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = CanvasPalette::of(cx);
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let history = self.history();
        let node = args.node;
        let id = &args.placement.placement_id;
        let (icon, color, title, detail, height, view, offline, alert) = match self.subject(id) {
            Some(Subject::Machine(key)) => {
                let m = self.fleet.machine(&key)?;
                let health = m.health();
                let status = m.absence().map_or_else(
                    || health.label().into(),
                    |why| why.replace("last seen ", ""),
                );
                let color = if health.is_strained() {
                    strained(cx)
                } else if m.is_online() {
                    cx.theme().blue
                } else {
                    palette.ink_muted
                };
                (
                    machine_icon(m.kind),
                    color,
                    m.name.clone(),
                    status,
                    0.,
                    View::Machine(key),
                    !m.is_online(),
                    health.is_strained(),
                )
            }
            Some(Subject::Run(key)) => {
                let run = self.fleet.run(&key)?;
                let strain = self.strain_from(run);
                let (icon, tint) = run_glyph(run.state, strain, cx);
                let detail = if history.is_some() && !compact {
                    match self.checkout(&key) {
                        Some((_, entry)) => {
                            format!("{} · {}", run.thread.last()?.at, entry.summary)
                        }
                        None => "No checkout recorded".into(),
                    }
                } else {
                    match strain {
                        Some(Strain::Memory) => {
                            format!("{} · memory", held(run.memory?.settled()?))
                        }
                        Some(Strain::Cpu) => format!("{:.0}% CPU", run.cpu?.settled()?),
                        None => run.state.label().into(),
                    }
                };
                (
                    icon,
                    tint,
                    run.title.clone(),
                    detail,
                    RUN_HEIGHT,
                    View::Run(key),
                    run.state == RunState::NoWord,
                    strain.is_some(),
                )
            }
            None => {
                let branch = self.branch(id)?;
                (
                    IconName::GitBranch,
                    palette.ink_muted,
                    branch.name.into(),
                    branch.revision(),
                    0.,
                    View::Run(self.run_behind(&branch)?.into()),
                    false,
                    false,
                )
            }
            Some(Subject::Queue) => return Some(self.queue_card(args, cx)),
            Some(Subject::Build(..)) => return self.build_card(args, cx),
        };
        let height = if history.is_some() {
            crate::history::History::size(&args.placement.target).height
        } else {
            height
        };
        let tone = if offline {
            NodeTone::Unavailable
        } else if alert {
            NodeTone::Stale
        } else {
            NodeTone::Neutral
        };
        let mut sheet = NodeSheet::new(
            SharedString::from(format!("summary-{}", id.as_str())),
            format!("{title}, {detail}"),
        )
        .corner_radius(CARD_RADIUS)
        .tone(tone)
        .selected(args.is_selected)
        .when(alert, |sheet| sheet.outline(color));
        let inspect = format!("Inspect {title}");
        let row = h_flex()
            .w_full()
            .h(rems(height / 16.))
            .px_2()
            .gap_2()
            .child(plate(icon, color, if compact { 1.375 } else { 1.125 }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(rems(if compact { 1.0 } else { 0.78 }))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_color(if alert {
                                palette.ink.blend(color.opacity(0.55))
                            } else {
                                palette.ink_muted
                            })
                            .text_size(rems(if compact { 0.87 } else { 0.71 }))
                            .truncate()
                            .child(detail),
                    ),
            );
        sheet = sheet.child(
            h_flex()
                .w_full()
                .child(div().flex_1().min_w_0().child(node.drag_area(row)))
                .when(args.zoom >= ROOM_FOR_BUTTONS, |row| {
                    row.child(
                        Button::new(SharedString::from(format!("inspect-{}", id.as_str())))
                            .ghost()
                            .xsmall()
                            .min_w(px(24.))
                            .min_h(px(24.))
                            .icon(IconName::ChevronRight)
                            .accessibility_label(inspect)
                            .tooltip("Inspect (Return)")
                            .on_click(
                                cx.listener(move |host, _, _, cx| host.open(view.clone(), cx)),
                            ),
                    )
                }),
        );
        for key in [PortKey::Assignment, PortKey::Contents, PortKey::Provider] {
            if node.is_connected(&key) {
                sheet = sheet.child(socket(node, key, tone, &palette));
            }
        }
        Some(sheet.into_any_element())
    }

    /// The colour that lights up a machine and its builds, while their queue is the one in hand.
    pub fn glow_of(&self, machine: &str, cx: &App) -> Option<Hsla> {
        settings::highlight(cx)
            .filter(|_| self.queue_in_hand() == Some(machine) && self.open_machine().is_none())
    }

    /// One build. Its place says when its turn comes, so nothing on the card does.
    fn build_card(
        &self,
        args: &HostNodeRenderArgs<'_>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let placement = &args.placement.placement_id;
        let (machine, build) = self.queue().build(placement)?;
        let palette = CanvasPalette::of(cx);
        let theme = cx.theme();
        let current = self.fleet.builds_on(machine).is_current();
        // What was compiling when a machine fell silent may be long done.
        let compiling = current && build.state == BuildState::Compiling;
        let (tint, sign) = match build.state {
            BuildState::Compiling if !current => (theme.muted_foreground, None),
            BuildState::Compiling => (theme.blue, Some((IconName::LoaderCircle, theme.blue))),
            BuildState::Waiting => (theme.muted_foreground, None),
            BuildState::Held(Hold::Disk) => (
                theme.muted_foreground,
                Some((IconName::HardDrive, strained(cx))),
            ),
            BuildState::Held(Hold::Other) => (
                theme.muted_foreground,
                Some((IconName::Pause, strained(cx))),
            ),
        };
        let told = if current {
            format!("{}, {}", build.name, build.state_label())
        } else {
            format!("{}, may be out of date", build.name)
        };
        // Far away, the glyph alone still marks one build.
        let glyph_only = args.zoom < 0.5;
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let row = h_flex()
            .id(SharedString::from(format!("{}-row", placement.as_str())))
            .relative()
            .w_full()
            .h(rems(BUILD_HEIGHT / 16.0))
            .px(rems(0.375))
            .gap(rems(0.375))
            .when(glyph_only, |row| row.justify_center())
            .child(if glyph_only {
                Icon::new(IconName::Hammer)
                    .size(rems(1.5))
                    .text_color(tint)
                    .into_any_element()
            } else {
                plate(IconName::Hammer, tint, 1.125)
            })
            .when(!glyph_only, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(if compact { 0.875 } else { 0.75 }))
                        .when(compiling, |name| name.font_weight(FontWeight::MEDIUM))
                        .when(
                            matches!(build.state, BuildState::Held(_)) || !current,
                            |name| name.text_color(palette.ink_muted),
                        )
                        .child(build.name.clone()),
                )
                .children(sign.map(|(sign, tint)| {
                    Icon::new(sign)
                        .size(rems(0.75))
                        .flex_shrink_0()
                        .text_color(tint)
                }))
            })
            .tooltip({
                let told = SharedString::from(told.clone());
                move |window, cx| Tooltip::new(told.clone()).build(window, cx)
            })
            .child(socket(
                args.node,
                PortKey::Contents,
                if compiling {
                    NodeTone::Active
                } else {
                    NodeTone::Neutral
                },
                &palette,
            ));
        let sheet = NodeSheet::new(SharedString::from(placement.as_str().to_string()), told)
            .tone(if current {
                NodeTone::Neutral
            } else {
                NodeTone::Unavailable
            })
            .corner_radius(CARD_RADIUS)
            .selected(args.is_selected)
            .glow(self.glow_of(machine, cx))
            .child(row);
        let faded = if self.recedes(Subject::Machine(machine.into())) {
            0.4
        } else {
            self.queue().opacity(placement)
        };
        Some(
            div()
                .w_full()
                .when(faded < 1.0, |card| card.opacity(faded))
                .child(sheet)
                .into_any_element(),
        )
    }

    fn queue_card(&self, args: &HostNodeRenderArgs<'_>, cx: &mut Context<Self>) -> AnyElement {
        let palette = CanvasPalette::of(cx);
        let node = args.node;
        let previewing = self.preview().is_some();
        let jobs = &self.fleet.queue;
        let compact = args.detail_level == SemanticDetailLevel::CompactSummary;
        let (title, trailing) = match self.fleet.origin {
            Origin::Synthetic => ("Queue", format!("{} waiting", jobs.len())),
            // No live source reports a queue, so never let this one look like a real job.
            Origin::Live { .. } => ("What if", "Example job".to_string()),
        };
        let mut sheet = NodeSheet::new("fleet-queue", "Queue")
            .corner_radius(CARD_RADIUS)
            .selected(args.is_selected)
            .child(
                SheetHeader::new(node, IconName::ListEnd, title)
                    .tint(cx.theme().magenta)
                    .trailing(trailing)
                    .dense(),
            );
        let chosen = self.selected_job().map(|job| job.id.as_str());
        for (ix, job) in jobs.iter().enumerate() {
            let selected = Some(job.id.as_str()) == chosen;
            let id = job.id.clone();
            sheet = sheet.child(
                v_flex()
                    .id(SharedString::from(format!("fleet-job-{}", job.id)))
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("Preview capacity for {}", job.title))
                    .tab_index(0)
                    // Two quick clicks are for the job, not for the card it is on.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |host, _, _, cx| host.select_job(&id, cx)))
                    .when(selected && previewing, |row| {
                        row.bg(palette.active.opacity(0.1))
                    })
                    .hover(|row| row.bg(palette.hairline))
                    .focus_visible(|row| row.bg(palette.active.opacity(0.2)))
                    .test_support()
                    .relative()
                    .w_full()
                    .px(rems(0.5))
                    .py(rems(0.3125))
                    .when(ix > 0, |row| {
                        row.border_t_1().border_color(palette.hairline)
                    })
                    .child(
                        h_flex()
                            .gap(rems(0.375))
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(compact, |title| title.text_size(rems(1.0)))
                                    .child(job.title.clone()),
                            )
                            .when(selected && jobs.len() > 1 && !compact, |line| {
                                line.child(small(
                                    if previewing {
                                        "Preview"
                                    } else if ix == 0 {
                                        "Next"
                                    } else {
                                        "Selected"
                                    },
                                    &palette,
                                ))
                            }),
                    )
                    .child(if compact {
                        small(
                            format!("{} GB · {} cores", gb(job.memory), job.cores),
                            &palette,
                        )
                        .text_size(rems(0.875))
                    } else {
                        small(
                            format!(
                                "{} GB memory, {} cores, {} GB disk",
                                gb(job.memory),
                                job.cores,
                                gb(job.disk)
                            ),
                            &palette,
                        )
                    })
                    .when(selected, |row| {
                        row.child(socket(node, PortKey::Provider, NodeTone::Active, &palette))
                    }),
            );
        }
        sheet
            .when(args.zoom >= ROOM_FOR_BUTTONS, |sheet| {
                sheet.child(
                    v_flex()
                        .w_full()
                        .px(rems(0.5))
                        .py(rems(0.375))
                        .border_t_1()
                        .border_color(palette.hairline)
                        .child(
                            Button::new("fleet-preview")
                                .xsmall()
                                .min_h(px(24.))
                                .outline()
                                .w_full()
                                .label(if previewing {
                                    "Clear preview"
                                } else {
                                    "Preview capacity"
                                })
                                .tooltip(if previewing {
                                    "Clear the preview (Esc)"
                                } else {
                                    "Compare memory, CPU and disk only. No job starts (⌘P)."
                                })
                                .on_click(cx.listener(|host, _, _, cx| host.toggle_preview(cx))),
                        ),
                )
            })
            .into_any_element()
    }

    fn run_card(
        &self,
        run: &Run,
        args: &HostNodeRenderArgs<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut palette = CanvasPalette::of(cx);
        palette.stale = strained(cx);
        let strain = self.strain_from(run);
        let blamed = strain.is_some();
        let id = SharedString::from(run.id.clone());
        let (icon, tint) = run_glyph(run.state, strain, cx);
        let card = h_flex()
            .relative()
            .w_full()
            .px(rems(0.5))
            .py(rems(0.25))
            .gap(rems(0.4375))
            .child(plate(icon, tint, 1.125))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(rems(1.0625))
                            .child(run.title.clone()),
                    )
                    .child(small(run.place(), &palette).truncate()),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .child(
                        div()
                            .line_height(rems(1.0625))
                            .when(blamed, |memory| {
                                memory
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.ink.blend(strained(cx).opacity(0.55)))
                            })
                            .child(match run.memory {
                                _ if strain == Some(Strain::Cpu) => {
                                    format!("{:.0}% CPU", run.cpu.map_or(0.0, |cpu| cpu.value))
                                }
                                Some(memory) if memory.settled().is_some() => held(memory.value),
                                Some(_) => "Unknown".into(),
                                None => run.active_s.map_or("Unknown".into(), ago),
                            }),
                    )
                    .child(small(run.state.label(), &palette)),
            )
            .child(socket(
                args.node,
                PortKey::Assignment,
                if blamed {
                    NodeTone::Stale
                } else {
                    NodeTone::Neutral
                },
                &palette,
            ));
        NodeSheet::new(id, format!("{}, {}", run.title, run.state.label()))
            .tone(if run.state == RunState::NoWord {
                NodeTone::Unavailable
            } else {
                NodeTone::Neutral
            })
            .when(blamed, |sheet| sheet.outline(strained(cx)))
            .corner_radius(CARD_RADIUS)
            .selected(args.is_selected)
            .child(args.node.drag_area(card))
            .into_any_element()
    }
}

pub fn run_glyph(state: RunState, strain: Option<Strain>, cx: &App) -> (IconName, Hsla) {
    let theme = cx.theme();
    match state {
        _ if strain == Some(Strain::Cpu) => (IconName::Cpu, strained(cx)),
        _ if strain == Some(Strain::Memory) => (IconName::MemoryStick, strained(cx)),
        RunState::Running | RunState::Starting | RunState::Open => (IconName::Bot, theme.blue),
        RunState::Waiting => (IconName::Clock, theme.magenta),
        RunState::Idle => (IconName::Bot, theme.muted_foreground),
        RunState::NeedsYou => (IconName::Hand, theme.magenta),
        RunState::NoWord => (IconName::CircleQuestionMark, theme.muted_foreground),
    }
}

pub fn small(text: impl Into<SharedString>, palette: &CanvasPalette) -> gpui_kit::Div {
    div()
        .text_size(rems(SMALL))
        .line_height(rems(0.9375))
        .text_color(palette.ink_muted)
        .child(text.into())
}
