//! Connects the fleet to the graph: which card stands for what, how they are wired, what is open,
//! and the placement preview.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use gpui_graph_canvas::{
    CanvasCaption, CanvasPalette, EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy,
    EdgePresentationStyle, EdgePresenter, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs,
    NodeTone,
};
use gpui_graph_workbench::{
    CanvasId, CanvasPlacement, CanvasPoint, ConnectionEndpoint, ConnectionId, ConnectionTarget,
    DependencyAvailability, GraphConnection, MeasuredNodeSize, OperationRegistry, PlacementId,
    PlacementTarget, RelationshipKind, WorkbenchOwner,
};
use gpui_kit::{AnyElement, App, Context, Hsla, Window};

use crate::cards::{
    MACHINE_HEIGHT, MACHINE_WIDTH, NEXT_JOB_PORT, OFFLINE_HEIGHT, QUEUE_HEIGHT, QUEUE_WIDTH,
    RUN_HEIGHT, RUN_WIDTH,
};
use crate::look::{level_color, strained};
use crate::telemetry::{Fleet, Job, Level, Machine, Run, RunState, Strain, best_place};

const QUEUE_ID: &str = "queue";
/// Clear of the margin the graph keeps around its origin, so no card is moved.
const ORIGIN: f32 = 48.0;
const QUEUE_GAP: f32 = 124.0;
const RUN_GAP: f32 = 60.0;
const ROW_GAP: f32 = 16.0;
/// Space between runs on the same machine, the least the graph allows between any two cards.
pub const RUN_ROW_GAP: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    Queue,
    Machine(&'static str),
    Run(&'static str),
}

/// How far into the fleet the window is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Fleet,
    Machine(&'static str),
    Run(&'static str),
}

/// A what-if for the next queued job. It exists only on this canvas.
#[derive(Debug, Clone)]
pub struct Preview {
    pub job: Job,
    /// Where the job would go, when anything fits.
    pub machine: Option<&'static str>,
    connection: Option<ConnectionId>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Light {
    #[default]
    Idle,
    Strained,
    Receding,
    Simulated,
}

type Lights = Arc<RwLock<BTreeMap<ConnectionId, Light>>>;

pub struct FleetHost {
    pub fleet: Fleet,
    owner: WorkbenchOwner,
    canvas_id: CanvasId,
    subjects: BTreeMap<PlacementId, Subject>,
    selected: Option<PlacementId>,
    view: View,
    preview: Option<Preview>,
    lights: Lights,
}

impl FleetHost {
    pub fn new(fleet: Fleet) -> Self {
        let mut owner =
            WorkbenchOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let canvas_id = owner
            .create_canvas("Fleet", None)
            .expect("an empty owner has room for a canvas")
            .canvas_id;
        let mut host = Self {
            fleet,
            owner,
            canvas_id,
            subjects: BTreeMap::new(),
            selected: None,
            view: View::Fleet,
            preview: None,
            lights: Lights::default(),
        };
        host.lay_out();
        host.relight();
        host
    }

    /// Show newer readings. Cards, camera, selection and the open view stay as they are; only a
    /// machine or run that came or went lays the fleet out again.
    pub fn refresh(&mut self, fleet: Fleet, cx: &mut Context<Self>) {
        let cards = |fleet: &Fleet| -> Vec<(&'static str, bool)> {
            let machines = fleet.machines.iter().map(|m| (m.id, m.is_online()));
            let runs = fleet.runs.iter().map(|run| (run.id, true));
            machines.chain(runs).collect()
        };
        let previewing = self.preview.is_some();
        self.clear_preview();
        if cards(&self.fleet) == cards(&fleet) {
            self.fleet = fleet;
        } else {
            let selected = self.selected.as_ref().and_then(|id| self.subject(id));
            let mut next = Self::new(fleet);
            // The edge presenter reads this same map.
            next.lights = Arc::clone(&self.lights);
            next.selected = selected.and_then(|subject| next.placement_of(subject).cloned());
            next.view = match self.view {
                View::Machine(id) if next.fleet.machine(id).is_some() => self.view,
                View::Run(id) if next.fleet.run(id).is_some() => self.view,
                _ => View::Fleet,
            };
            *self = next;
        }
        if previewing {
            self.toggle_preview(cx);
        }
        self.relight();
        cx.notify();
    }

    /// Queue, machines and runs in three columns. Runs are centred on the machine they live on, so
    /// a single run is reached by a straight line.
    fn lay_out(&mut self) {
        let machines_x = ORIGIN + QUEUE_WIDTH + QUEUE_GAP;
        let runs_x = machines_x + MACHINE_WIDTH + RUN_GAP;
        let mut top = ORIGIN;
        let mut runs_below = ORIGIN;
        let mut queue_y = 0.0;
        let fleet = self.fleet.clone();
        let best = fleet
            .queue
            .first()
            .and_then(|job| best_place(&fleet.machines, job));
        for machine in &fleet.machines {
            let height = if machine.is_online() {
                MACHINE_HEIGHT
            } else {
                OFFLINE_HEIGHT
            };
            let port = height * 0.5;
            let runs: Vec<&Run> = fleet.runs_on(machine.id).collect();
            let block = (runs.len() as f32 * (RUN_HEIGHT + RUN_ROW_GAP) - RUN_ROW_GAP).max(0.0);
            // More runs than fit beside one machine push it down, clear of the runs above.
            top += (runs_below - (top + port - block * 0.5)).max(0.0);
            self.place(
                Subject::Machine(machine.id),
                PlacementTarget::Machine {
                    resource_id: machine.id.into(),
                    label: machine.name.into(),
                },
                CanvasPoint::new(machines_x, top),
            );
            if best.is_some_and(|best| best.id == machine.id) {
                queue_y = top + port - NEXT_JOB_PORT;
            }
            let mut run_y = top + port - block * 0.5;
            for run in runs {
                self.place(
                    Subject::Run(run.id),
                    PlacementTarget::ActiveRun {
                        run_id: run.id.into(),
                        thread_title: run.title.into(),
                    },
                    CanvasPoint::new(runs_x, run_y),
                );
                self.wire(
                    RelationshipKind::AssignedTo,
                    ConnectionEndpoint::MachineNode {
                        resource_id: machine.id.into(),
                    },
                    ConnectionTarget::WorkAssignment {
                        work_id: run.id.into(),
                    },
                );
                run_y += RUN_HEIGHT + RUN_ROW_GAP;
            }
            if block > 0.0 {
                runs_below = run_y;
            }
            top += height + ROW_GAP;
        }
        self.place(
            Subject::Queue,
            PlacementTarget::ActiveRun {
                run_id: QUEUE_ID.into(),
                thread_title: "Queue".into(),
            },
            CanvasPoint::new(ORIGIN, queue_y),
        );
    }

    fn place(&mut self, subject: Subject, target: PlacementTarget, position: CanvasPoint) {
        let placement_id = self
            .owner
            .place_external_reference(&self.canvas_id, target, position)
            .expect("a fleet fits on one canvas");
        self.subjects.insert(placement_id, subject);
    }

    fn wire(
        &mut self,
        relationship: RelationshipKind,
        from: ConnectionEndpoint,
        to: ConnectionTarget,
    ) -> ConnectionId {
        self.owner
            .connect(&self.canvas_id, relationship, from, to)
            .expect("both cards are on the canvas")
            .connection_id
    }

    pub fn subject(&self, placement_id: &PlacementId) -> Option<Subject> {
        self.subjects.get(placement_id).copied()
    }

    pub fn placement_of(&self, subject: Subject) -> Option<&PlacementId> {
        self.subjects
            .iter()
            .find(|(_, candidate)| **candidate == subject)
            .map(|(placement_id, _)| placement_id)
    }

    pub const fn view(&self) -> View {
        self.view
    }

    pub const fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// The machine being looked at, directly or through one of its runs.
    pub fn open_machine(&self) -> Option<&Machine> {
        match self.view {
            View::Fleet => None,
            View::Machine(id) => self.fleet.machine(id),
            View::Run(id) => self.fleet.machine(self.fleet.run(id)?.machine),
        }
    }

    /// The machine to look at first.
    pub fn strained_machine(&self) -> Option<&Machine> {
        self.fleet
            .machines
            .iter()
            .filter(|machine| machine.health().is_strained())
            .max_by_key(|machine| machine.health().level)
    }

    /// What this run is using too much of, if it is the one behind its machine's strain.
    pub fn strain_from(&self, run: &Run) -> Option<Strain> {
        let machine = self.fleet.machine(run.machine)?;
        let (behind, strain) = self.fleet.run_behind_strain(machine)?;
        (behind.id == run.id).then_some(strain)
    }

    pub fn is_behind_strain(&self, run: &Run) -> bool {
        self.strain_from(run).is_some()
    }

    /// Whether a card steps back because another machine is open.
    pub fn recedes(&self, subject: Subject) -> bool {
        let Some(open) = self.open_machine() else {
            return false;
        };
        match subject {
            Subject::Queue => true,
            Subject::Machine(id) => id != open.id,
            Subject::Run(id) => self.fleet.run(id).is_none_or(|run| run.machine != open.id),
        }
    }

    pub fn open(&mut self, view: View, cx: &mut Context<Self>) {
        let subject = match view {
            View::Fleet => None,
            View::Machine(id) => Some(Subject::Machine(id)),
            View::Run(id) => Some(Subject::Run(id)),
        };
        if let Some(subject) = subject {
            self.selected = self.placement_of(subject).cloned();
            self.clear_preview();
        }
        self.view = view;
        self.relight();
        cx.notify();
    }

    /// Step out one level: run, machine, fleet. Then clear a preview. `false` when already out.
    pub fn step_back(&mut self, cx: &mut Context<Self>) -> bool {
        match self.view {
            View::Run(id) => {
                let machine = self.fleet.run(id).map(|run| run.machine);
                self.open(machine.map_or(View::Fleet, View::Machine), cx);
            }
            View::Machine(_) => self.open(View::Fleet, cx),
            View::Fleet if self.preview.is_some() => {
                self.clear_preview();
                self.relight();
                cx.notify();
            }
            View::Fleet => return false,
        }
        true
    }

    /// Compare the next job with every machine and draw where it would go. Nothing leaves this
    /// process: the only change is one connection on this in-memory canvas.
    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.clear_preview();
        } else if let Some(job) = self.fleet.queue.first().cloned() {
            let machine = best_place(&self.fleet.machines, &job).map(|machine| machine.id);
            let connection = machine
                .and_then(|id| self.placement_of(Subject::Machine(id)).cloned())
                .map(|placement_id| {
                    self.wire(
                        RelationshipKind::Contains,
                        ConnectionEndpoint::ActiveRunNode {
                            run_id: QUEUE_ID.into(),
                        },
                        ConnectionTarget::Container { placement_id },
                    )
                });
            self.view = View::Fleet;
            self.preview = Some(Preview {
                job,
                machine,
                connection,
            });
        }
        self.relight();
        cx.notify();
    }

    fn clear_preview(&mut self) {
        if let Some(connection) = self.preview.take().and_then(|preview| preview.connection) {
            let removed = self.owner.disconnect(&self.canvas_id, &connection);
            debug_assert!(matches!(removed, Ok(true)), "the preview drew this wire");
        }
    }

    pub fn connections(&self) -> &[GraphConnection] {
        self.owner
            .canvas(&self.canvas_id)
            .map_or(&[], |canvas| &canvas.connections)
    }

    fn relight(&mut self) {
        let lights = self
            .connections()
            .iter()
            .map(|connection| {
                let light = match &connection.to {
                    ConnectionTarget::WorkAssignment { work_id } => {
                        let run = self.fleet.run(work_id);
                        if run.is_some_and(|run| self.recedes(Subject::Run(run.id))) {
                            Light::Receding
                        } else if run.is_some_and(|run| self.is_behind_strain(run)) {
                            Light::Strained
                        } else {
                            Light::Idle
                        }
                    }
                    _ => Light::Simulated,
                };
                (connection.connection_id.clone(), light)
            })
            .collect();
        if let Ok(mut shared) = self.lights.write() {
            *shared = lights;
        }
    }

    pub fn edge_presenter(&self) -> Arc<dyn EdgePresenter> {
        Arc::new(FleetWires {
            lights: self.lights.clone(),
        })
    }
}

impl GraphCanvasHost for FleetHost {
    fn owner<'a>(&'a self, _: &'a App) -> &'a WorkbenchOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        self.selected.clone()
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        self.selected = placement_id;
        cx.notify();
    }

    fn activate_placement(
        &mut self,
        placement_id: &PlacementId,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.subject(placement_id) {
            Some(Subject::Machine(id)) => self.open(View::Machine(id), cx),
            Some(Subject::Run(id)) => self.open(View::Run(id), cx),
            Some(Subject::Queue) => self.toggle_preview(cx),
            None => {}
        }
    }

    fn placement_tone(&self, placement_id: &PlacementId, _: &App) -> NodeTone {
        let is_strained = match self.subject(placement_id) {
            Some(Subject::Machine(id)) => self
                .fleet
                .machine(id)
                .is_some_and(|machine| machine.health().is_strained()),
            Some(Subject::Run(id)) => self
                .fleet
                .run(id)
                .is_some_and(|run| self.is_behind_strain(run)),
            _ => false,
        };
        if is_strained {
            NodeTone::Stale
        } else {
            NodeTone::Neutral
        }
    }

    fn external_status(&self, target: &PlacementTarget, _: &App) -> ExternalStatus {
        let label = match target {
            PlacementTarget::Machine { resource_id, .. } => self
                .fleet
                .machine(resource_id)
                .filter(|machine| machine.is_online())
                .map(|machine| machine.health().label()),
            PlacementTarget::ActiveRun { run_id, .. } if run_id == QUEUE_ID => Some("Waiting"),
            PlacementTarget::ActiveRun { run_id, .. } => self
                .fleet
                .run(run_id)
                .filter(|run| run.state != RunState::NoWord)
                .map(|run| run.state.label()),
            _ => None,
        };
        label.map_or(ExternalStatus::Unavailable, |label| {
            ExternalStatus::Reported {
                label: label.into(),
            }
        })
    }

    fn placement_accent(&self, placement_id: &PlacementId, cx: &App) -> Option<Hsla> {
        if self.placement_tone(placement_id, cx) != NodeTone::Stale {
            return None;
        }
        let level = match self.subject(placement_id)? {
            Subject::Machine(id) => self.fleet.machine(id)?.health().level,
            _ => Some(Level::Strained),
        };
        Some(level_color(level, cx))
    }

    fn node_size_hint(&self, placement: &CanvasPlacement, _: &App) -> Option<MeasuredNodeSize> {
        let (width, height) = match self.subject(&placement.placement_id)? {
            Subject::Queue => (QUEUE_WIDTH, QUEUE_HEIGHT),
            Subject::Machine(id) if self.fleet.machine(id)?.is_online() => {
                (MACHINE_WIDTH, MACHINE_HEIGHT)
            }
            Subject::Machine(_) => (MACHINE_WIDTH, OFFLINE_HEIGHT),
            Subject::Run(_) => (RUN_WIDTH, RUN_HEIGHT),
        };
        Some(MeasuredNodeSize { width, height })
    }

    fn captions(&self, _: &App) -> Vec<CanvasCaption> {
        let machines_x = ORIGIN + QUEUE_WIDTH + QUEUE_GAP;
        [
            ("Machines", machines_x),
            ("Agent runs", machines_x + MACHINE_WIDTH + RUN_GAP),
        ]
        .map(|(text, x)| CanvasCaption {
            text: text.into(),
            position: CanvasPoint::new(x, ORIGIN - 24.0),
        })
        .into()
    }

    fn move_placement(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        position: CanvasPoint,
        cx: &mut Context<Self>,
    ) {
        // Only the drawing moves. A rejected move leaves the card where it was.
        if self
            .owner
            .move_placement(canvas_id, placement_id, position)
            .is_ok()
        {
            cx.notify();
        }
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.card(args, cx)
    }
}

struct FleetWires {
    lights: Lights,
}

impl FleetWires {
    fn light(&self, connection: &GraphConnection) -> Option<Light> {
        self.lights
            .read()
            .ok()?
            .get(&connection.connection_id)
            .copied()
    }
}

impl EdgePresenter for FleetWires {
    fn id(&self) -> &str {
        "fleet.wires"
    }

    fn style(
        &self,
        connection: &GraphConnection,
        _: &WorkbenchOwner,
        cx: &App,
    ) -> Option<EdgePresentationStyle> {
        let palette = CanvasPalette::of(cx);
        let (stroke_color, stroke_width_px) = match self.light(connection)? {
            Light::Idle => (palette.idle, 1.25),
            Light::Strained => (strained(cx), 2.0),
            Light::Receding => (palette.idle.opacity(0.35), 1.0),
            Light::Simulated => (palette.active, 1.75),
        };
        let simulated = self.light(connection) == Some(Light::Simulated);
        Some(EdgePresentationStyle {
            stroke_color,
            stroke_width_px,
            curvature: 0.45,
            dashed: simulated,
            badge_label: String::new(),
        })
    }

    fn decoration(
        &self,
        connection: &GraphConnection,
        _: &WorkbenchOwner,
        _: &App,
    ) -> EdgeDecoration {
        let light = self.light(connection).unwrap_or_default();
        EdgeDecoration {
            emphasis: match light {
                Light::Strained | Light::Simulated => EdgeEmphasis::Active,
                Light::Idle => EdgeEmphasis::Normal,
                Light::Receding => EdgeEmphasis::Quiet,
            },
            arrow: false,
            label: EdgeLabelPolicy::Hidden,
            ..EdgeDecoration::default()
        }
    }
}
