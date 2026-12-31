//! What is known about the open machine or run, beside the graph.

use gpui_graph_canvas::CanvasPalette;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, relative, rems,
};

use crate::cards::{run_glyph, small};
use crate::host::{FleetHost, View};
use crate::look::{Trace, level_color, machine_icon, plate, sparkline, strained, verdict};
use crate::telemetry::{self, CPU, MEMORY, Machine, Run, Speaker, Strain, ago, gb};

impl FleetHost {
    pub fn pane(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let machine = self.open_machine()?;
        let run = match self.view() {
            View::Run(id) => self.fleet.run(&id),
            _ => None,
        };
        let body = match run {
            Some(run) => self.run_detail(run, machine, cx),
            None => self.machine_detail(machine, cx),
        };
        Some(
            v_flex()
                .size_full()
                .text_size(rems(0.75))
                .line_height(rems(1.125))
                .child(self.trail(machine, run, cx))
                .child(
                    div()
                        .id("fleet-pane-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(body.px(rems(0.75)).pb(rems(0.75))),
                )
                .into_any_element(),
        )
    }

    /// Where this is in the fleet. Each step is a way back.
    fn trail(
        &self,
        machine: &Machine,
        run: Option<&Run>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = CanvasPalette::of(cx);
        let id = machine.id.clone();
        let step =
            |key: &'static str, label: SharedString| Button::new(key).small().ghost().label(label);
        h_flex()
            .h(rems(2.0))
            .flex_shrink_0()
            .px(rems(0.375))
            .gap(rems(0.125))
            .text_color(palette.ink_muted)
            .child(
                step(
                    "fleet-back",
                    if self.history().is_some() {
                        "History"
                    } else {
                        "Machines"
                    }
                    .into(),
                )
                .icon(IconName::ArrowLeft)
                .tooltip("Back to the Compute overview")
                .on_click(cx.listener(|host, _, _, cx| host.open(View::Fleet, cx))),
            )
            .when(run.is_some(), |trail| {
                trail
                    .child(Icon::new(IconName::ChevronRight).size(rems(0.6875)))
                    .child(
                        step("fleet-back-machine", machine.name.clone().into())
                            .tooltip("Back to this machine (Esc)")
                            .on_click(cx.listener(move |host, _, _, cx| {
                                host.open(View::Machine(id.clone()), cx);
                            })),
                    )
            })
    }

    fn machine_detail(&self, machine: &Machine, cx: &mut Context<Self>) -> Div {
        let palette = CanvasPalette::of(cx);
        let health = machine.health();
        let tint = if health.is_strained() {
            level_color(health.level, cx)
        } else {
            cx.theme().blue
        };
        let reading =
            machine
                .seconds_since_heard()
                .map_or("no reading".into(), |age| match machine.is_online() {
                    true => format!("read {}", ago(age)),
                    false => format!("last seen {}", ago(age)),
                });
        v_flex()
            .gap(rems(0.75))
            .child(title(
                plate(machine_icon(machine.kind), tint, 1.625),
                machine.name.clone(),
                if machine.cores == 0 {
                    reading
                } else {
                    format!("{}, {} cores, {reading}", machine.system, machine.cores)
                },
                Some(verdict(&health, cx)),
                &palette,
            ))
            .child(
                v_flex()
                    .id("fleet-verdict")
                    .p(rems(0.5))
                    .gap(rems(0.125))
                    .rounded(cx.theme().radius)
                    .bg(if health.is_strained() {
                        tint.opacity(0.10)
                    } else {
                        cx.theme().muted
                    })
                    .children(health.because.iter().map(|why| div().child(why.clone())))
                    .children(health.not_judged.iter().map(|why| {
                        div()
                            .text_color(palette.ink_muted)
                            .child(format!("{why}. Not judged."))
                    }))
                    .test_support(),
            )
            .when(machine.is_online(), |body| {
                let estimated = machine.cpu.is_some_and(|cpu| cpu.is_estimate());
                body.child(chart(
                    if estimated { "CPU, estimated" } else { "CPU" },
                    machine.cpu.map(|cpu| {
                        let about = if estimated { "~" } else { "" };
                        format!("{about}{:.0}%", cpu.value)
                    }),
                    &machine.cpu_history,
                    Trace {
                        height: 2.75,
                        thresholds: CPU,
                        estimated,
                        limit: !estimated,
                        remaining: false,
                    },
                    &palette,
                    cx,
                ))
                .child(chart(
                    "Memory available",
                    machine.memory.available.map(|available| {
                        format!("{} of {} GB", gb(available.value), gb(machine.memory.total))
                    }),
                    &machine.memory_history,
                    Trace {
                        height: 2.75,
                        thresholds: MEMORY,
                        estimated: false,
                        limit: true,
                        remaining: true,
                    },
                    &palette,
                    cx,
                ))
                .child(self.resource_use(machine, cx))
                .child(fact(
                    IconName::HardDrive,
                    "Disk free",
                    machine.disk_free.map_or("Not reported".into(), |disk| {
                        let age = if disk.is_fresh() {
                            String::new()
                        } else {
                            format!(", {}", ago(disk.age_s))
                        };
                        format!("{} GB{age}", gb(disk.value))
                    }),
                    &palette,
                ))
            })
            .when(!machine.is_online(), |body| {
                body.child(small(
                    "There is no current reading, so nothing here is shown as if there were.",
                    &palette,
                ))
            })
    }

    /// Rank recent measurements of the strained resource, largest first. Each opens its conversation.
    fn resource_use(&self, machine: &Machine, cx: &mut Context<Self>) -> Div {
        let palette = CanvasPalette::of(cx);
        let mut runs: Vec<&Run> = self.fleet.runs_on(&machine.id).collect();
        let cpu = machine.strain() == Some(Strain::Cpu);
        let held = |run: &Run| (if cpu { run.cpu } else { run.memory }).and_then(|r| r.settled());
        runs.sort_by(|a, b| held(b).unwrap_or(0.0).total_cmp(&held(a).unwrap_or(0.0)));
        let total = if cpu { 100.0 } else { machine.memory.total };
        let reported = runs.iter().any(|run| held(run).is_some());
        let heading = match (reported, runs.is_empty()) {
            (true, _) if cpu => "CPU by run",
            (true, _) => "Memory by run",
            (false, false) => "Agent runs",
            (false, true) => "No agent runs here",
        };
        let share_bar = |gb: f32, color| {
            div()
                .h(rems(0.1875))
                .w_full()
                .rounded_full()
                .bg(palette.hairline.opacity(0.6))
                .child(
                    div()
                        .h_full()
                        .w(relative((gb / total).clamp(0.0, 1.0)))
                        .rounded_full()
                        .bg(color),
                )
        };
        let mut list = v_flex().child(section(heading, &palette));
        for run in runs {
            let id = run.id.clone();
            let blamed = self.is_behind_strain(run);
            let memory = held(run);
            let color = if blamed {
                strained(cx)
            } else {
                cx.theme().blue
            };
            list = list.child(
                v_flex()
                    .id(SharedString::from(format!("fleet-holder-{id}")))
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("Open {}", run.title))
                    .tab_index(0)
                    .py(rems(0.25))
                    .px(rems(0.375))
                    .mx(rems(-0.375))
                    .gap(rems(0.1875))
                    .rounded(cx.theme().radius)
                    .cursor_pointer()
                    .hover(|row| row.bg(cx.theme().muted))
                    .focus_visible(|row| row.bg(cx.theme().muted))
                    .on_click(
                        cx.listener(move |host, _, _, cx| host.open(View::Run(id.clone()), cx)),
                    )
                    .child(
                        h_flex()
                            .gap(rems(0.375))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .when(blamed, |name| name.font_weight(FontWeight::SEMIBOLD))
                                    .child(run.title.clone()),
                            )
                            .child(memory.map_or_else(
                                || run.active_s.map_or("Unknown".into(), ago),
                                |v| {
                                    if cpu {
                                        format!("{v:.0}%")
                                    } else {
                                        telemetry::held(v)
                                    }
                                },
                            ))
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(rems(0.6875))
                                    .text_color(palette.ink_muted),
                            ),
                    )
                    .children(memory.map(|memory| share_bar(memory, color)))
                    .test_support(),
            );
        }
        if !reported {
            let note = "No recent measurements for these runs.";
            return list.when(heading == "Agent runs", |list| {
                list.child(small(note, &palette).pt(rems(0.25)))
            });
        }
        if cpu {
            return list;
        }
        list.when_some(self.fleet.other_memory(machine), |list, other| {
            list.child(
                v_flex()
                    .py(rems(0.25))
                    .gap(rems(0.1875))
                    .child(
                        h_flex()
                            .text_color(palette.ink_muted)
                            .child(div().flex_1().child("Everything else"))
                            .child(format!("{} GB", gb(other)))
                            .child(div().w(rems(1.0625))),
                    )
                    .child(share_bar(other, palette.idle)),
            )
        })
    }

    fn checkout_detail(&self, run: &Run, cx: &mut Context<Self>) -> Option<Div> {
        if self.fleet.origin != telemetry::Origin::Synthetic {
            return None;
        }
        let (branch, entry) = self.checkout(&run.id)?;
        let palette = CanvasPalette::of(cx);
        let revision = entry
            .commit
            .map_or_else(|| "Commit unverified".to_owned(), |c| format!("Commit {c}"));
        Some(
            v_flex()
                .gap_1()
                .child(section("Sample checkout", &palette))
                .child(div().child(revision))
                .children(
                    branch
                        .checkouts
                        .iter()
                        .filter(|other| other.run != run.id)
                        .filter_map(|other| Some((other, self.fleet.run(other.run)?)))
                        .map(|(other, other_run)| {
                            // Sharing a branch says nothing about sharing a commit.
                            let relation = match (entry.commit, other.commit) {
                                (Some(a), Some(b)) if a == b => "Same branch, same commit".into(),
                                (Some(_), Some(b)) => format!("Same branch, at {b} instead"),
                                _ => "Same branch, shared commit unverified".to_owned(),
                            };
                            v_flex()
                                .gap_1()
                                .items_start()
                                .child(div().child(relation))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "fleet-related-{}",
                                        other.run
                                    )))
                                    .small()
                                    .outline()
                                    .label(other_run.title.clone())
                                    .on_click(cx.listener(move |host, _, _, cx| {
                                        host.open(View::Run(other.run.into()), cx)
                                    })),
                                )
                        }),
                ),
        )
    }

    fn run_detail(&self, run: &Run, machine: &Machine, cx: &mut Context<Self>) -> Div {
        let palette = CanvasPalette::of(cx);
        let (icon, tint) = run_glyph(run.state, self.strain_from(run), cx);
        let held = run.memory.and_then(|memory| memory.settled());
        v_flex()
            .gap(rems(0.75))
            .child(title(
                plate(icon, tint, 1.625),
                run.title.clone(),
                {
                    let state = run.state.label().to_lowercase();
                    if run.started.is_empty() {
                        format!("{}, {state}", run.agent)
                    } else {
                        format!("{}, {state}, since {}", run.agent, run.started)
                    }
                },
                None,
                &palette,
            ))
            .children(self.strain_from(run).map(|strain| {
                let share = match strain {
                    Strain::Memory => format!(
                        "{} of {} GB on {}",
                        gb(held.unwrap_or(0.0)),
                        gb(machine.memory.total),
                        machine.name,
                    ),
                    Strain::Cpu => format!(
                        "{:.0}% CPU on {}",
                        run.cpu.map_or(0.0, |cpu| cpu.value),
                        machine.name,
                    ),
                };
                div()
                    .id("fleet-blame")
                    .p(rems(0.5))
                    .rounded(cx.theme().radius)
                    .bg(strained(cx).opacity(0.10))
                    .child(format!("{share} · largest reported share"))
                    .test_support()
            }))
            .child(
                v_flex()
                    .when(!run.workspace.is_empty(), |facts| {
                        facts
                            .child(fact(
                                IconName::Folder,
                                "Workspace",
                                run.workspace.clone(),
                                &palette,
                            ))
                            .child(fact(
                                IconName::GitBranch,
                                "Branch",
                                run.branch.clone(),
                                &palette,
                            ))
                    })
                    .children(held.map(|memory| {
                        let value = telemetry::held(memory);
                        fact(IconName::MemoryStick, "Memory", value, &palette)
                    }))
                    .children(run.cpu.and_then(|cpu| cpu.settled()).map(|cpu| {
                        fact(
                            IconName::Cpu,
                            "CPU",
                            format!("{cpu:.0}% of the machine"),
                            &palette,
                        )
                    }))
                    .when(!run.doing.is_empty(), |facts| {
                        let doing = run.doing.clone();
                        facts.child(fact(IconName::Terminal, "Running", doing, &palette))
                    })
                    .children(run.active_s.map(|seconds| {
                        fact(IconName::Activity, "Last activity", ago(seconds), &palette)
                    }))
                    .child(fact(
                        machine_icon(machine.kind),
                        "Machine",
                        machine.name.clone(),
                        &palette,
                    )),
            )
            .children(self.checkout_detail(run, cx))
            .child(
                v_flex()
                    .id("fleet-thread")
                    .gap(rems(0.625))
                    .child(section(
                        if run.delta.is_some() {
                            "Conversation in Delta"
                        } else if run.thread.is_empty() {
                            "No conversation linked"
                        } else {
                            "Conversation"
                        },
                        &palette,
                    ))
                    .when_some(run.delta.as_ref(), |part, thread| {
                        part.child(small(thread.evidence(), &palette)).when_some(
                            thread.url(),
                            |part, url| {
                                part.child(
                                    Button::new("fleet-delta")
                                        .small()
                                        .outline()
                                        .label("Open in Delta")
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            },
                        )
                    })
                    .children(run.thread.iter().map(|turn| {
                        let (icon, who, tint) = match turn.speaker {
                            Speaker::Person => (IconName::User, "You", cx.theme().magenta),
                            Speaker::Agent => (IconName::Bot, run.agent.as_str(), cx.theme().blue),
                            Speaker::Command => (IconName::Terminal, "Command", palette.ink_muted),
                        };
                        h_flex()
                            .items_start()
                            .gap(rems(0.5))
                            .child(plate(icon, tint, 1.125))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .gap(rems(0.375))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(who.to_owned()),
                                            )
                                            .child(small(turn.at, &palette)),
                                    )
                                    .child(
                                        div()
                                            .when(turn.speaker == Speaker::Command, |text| {
                                                text.text_color(palette.ink_muted)
                                            })
                                            .child(turn.text),
                                    ),
                            )
                    }))
                    .test_support(),
            )
    }
}

fn title(
    plate: AnyElement,
    name: String,
    detail: String,
    trailing: Option<AnyElement>,
    palette: &CanvasPalette,
) -> Div {
    h_flex()
        .gap(rems(0.5))
        .child(plate)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(rems(0.875))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(small(detail, palette).truncate()),
        )
        .children(trailing)
}

fn section(text: &'static str, palette: &CanvasPalette) -> Div {
    div()
        .text_size(rems(0.6875))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.ink_muted)
        .child(text)
}

fn fact(icon: IconName, label: &'static str, value: String, palette: &CanvasPalette) -> Div {
    h_flex()
        .h(rems(1.5))
        .gap(rems(0.375))
        .child(
            Icon::new(icon)
                .size(rems(0.8125))
                .text_color(palette.ink_muted),
        )
        .child(div().flex_1().text_color(palette.ink_muted).child(label))
        .child(value)
}

/// A history under its current figure, with the point where strain begins spelled out.
fn chart(
    label: &'static str,
    figure: Option<String>,
    history: &[Option<f32>],
    trace: Trace,
    palette: &CanvasPalette,
    cx: &App,
) -> Div {
    let latest = history.last().copied().flatten();
    let level = latest
        .filter(|_| !trace.estimated)
        .map(|used| trace.thresholds.level(used));
    let ink = palette.ink.blend(level_color(level, cx).opacity(0.5));
    let strained_at = trace.thresholds.strained();
    let limit = if trace.remaining {
        format!("Strained below {:.0}%", 100.0 - strained_at)
    } else {
        format!("Strained from {strained_at:.0}%")
    };
    v_flex()
        .gap(rems(0.25))
        .child(
            h_flex()
                .child(div().flex_1().child(section(label, palette)))
                .children(figure.map(|figure| {
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink)
                        .child(figure)
                })),
        )
        .child(sparkline(history, trace, cx))
        .child(
            h_flex()
                .child(small("15 min ago", palette).flex_1())
                .when(trace.limit, |line| line.child(small(limit, palette)))
                .child(small("Now", palette).flex_1().text_right()),
        )
}
