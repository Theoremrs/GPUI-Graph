//! Connects the fleet to the graph: which card stands for what, how they are wired, what is open,
//! and the placement preview.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use gpui_graph::{
    CanvasId, CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionEndpoint, ConnectionId,
    ConnectionTarget, DependencyAvailability, GraphConnection, GraphOwner, MeasuredNodeSize,
    OperationRegistry, PlacementId, PlacementTarget, RelationshipKind,
};
use gpui_graph_canvas::{
    CanvasCaption, CanvasPalette, EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy,
    EdgePresentationStyle, EdgePresenter, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs,
    NodeTone,
};
use gpui_kit::{AnyElement, App, Context, Hsla, Window};

use crate::cards::{
    MACHINE_HEIGHT, MACHINE_WIDTH, NEXT_JOB_PORT, OFFLINE_HEIGHT, QUEUE_HEIGHT, QUEUE_WIDTH,
    RUN_HEIGHT, RUN_WIDTH,
};
use crate::history::History;
use crate::look::{level_color, strained};
use crate::telemetry::{Fleet, Job, Level, Machine, Origin, Run, RunState, Strain, best_place};

const QUEUE_ID: &str = "queue";
/// Clear of the margin the graph keeps around its origin, so no card is moved.
const ORIGIN: f32 = 48.0;
const QUEUE_GAP: f32 = 124.0;
const RUN_GAP: f32 = 60.0;
const ROW_GAP: f32 = 16.0;
/// Space between runs on the same machine, the least the graph allows between any two cards.
pub const RUN_ROW_GAP: f32 = 14.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    Queue,
    Machine(String),
    Run(String),
}

/// How far into the fleet the window is looking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    Fleet,
    Machine(String),
    Run(String),
}

/// A what-if for the next queued job. It exists only on this canvas.
#[derive(Debug, Clone)]
pub struct Preview {
    pub job: Job,
    /// Where the job would go, when anything fits.
    pub machine: Option<String>,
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
    owner: GraphOwner,
    canvas_id: CanvasId,
    subjects: BTreeMap<PlacementId, Subject>,
    moved: BTreeSet<PlacementId>,
    selected: Option<PlacementId>,
    view: View,
    pub selected_job: usize,
    history: Option<History>,
    in_history: bool,
    preview: Option<Preview>,
    lights: Lights,
}

impl FleetHost {
    pub fn new(fleet: Fleet) -> Self {
        let mut owner =
            GraphOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let canvas_id = owner
            .create_canvas("Fleet", None)
            .expect("an empty owner has room for a canvas")
            .canvas_id;
        let mut host = Self {
            fleet,
            owner,
            canvas_id,
            subjects: BTreeMap::new(),
            moved: BTreeSet::new(),
            selected: None,
            view: View::Fleet,
            selected_job: 0,
            history: None,
            in_history: false,
            preview: None,
            lights: Lights::default(),
        };
        host.lay_out();
        host.relight();
        host
    }

    /// Match by domain identity. Reply order is incidental, and an assignment
    /// can change even if neither endpoint was added or removed.
    pub fn refresh(&mut self, mut fleet: Fleet, cx: &mut Context<Self>) {
        self.in_history = false;
        self.history = None;
        let machine_order: BTreeMap<_, _> = self
            .fleet
            .machines
            .iter()
            .enumerate()
            .map(|(ix, m)| (m.id.as_str(), ix))
            .collect();
        let run_order: BTreeMap<_, _> = self
            .fleet
            .runs
            .iter()
            .enumerate()
            .map(|(ix, r)| (r.id.as_str(), ix))
            .collect();
        fleet.machines.sort_by_key(|m| {
            machine_order
                .get(m.id.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        fleet
            .runs
            .sort_by_key(|r| run_order.get(r.id.as_str()).copied().unwrap_or(usize::MAX));
        let changed = fleet.machines.len() != self.fleet.machines.len()
            || fleet.runs.len() != self.fleet.runs.len()
            || fleet
                .machines
                .iter()
                .zip(&self.fleet.machines)
                .any(|(a, b)| a.id != b.id || a.is_online() != b.is_online() || a.name != b.name)
            || fleet
                .runs
                .iter()
                .zip(&self.fleet.runs)
                .any(|(a, b)| a.id != b.id || a.machine != b.machine || a.title != b.title);

        let previewing = self.preview.is_some();
        self.clear_preview();
        self.fleet = fleet;
        if self.selected_job >= self.fleet.queue.len() {
            self.selected_job = 0;
        }
        if changed {
            let stale: Vec<_> = self
                .connections()
                .iter()
                .filter_map(|wire| {
                    let (
                        ConnectionEndpoint::MachineNode { resource_id },
                        ConnectionTarget::WorkAssignment { work_id },
                    ) = (&wire.from, &wire.to)
                    else {
                        return None;
                    };
                    self.fleet
                        .run(work_id)
                        .is_none_or(|r| r.machine != *resource_id)
                        .then(|| wire.connection_id.clone())
                })
                .collect();
            for id in stale {
                self.owner
                    .disconnect(&self.canvas_id, &id)
                    .expect("in-memory assignment");
            }
            let removed: Vec<_> = self
                .subjects
                .iter()
                .filter(|(_, subject)| match subject {
                    Subject::Machine(id) => self.fleet.machine(id).is_none(),
                    Subject::Run(id) => self.fleet.run(id).is_none(),
                    Subject::Queue => false,
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in removed {
                self.subjects.remove(&id);
                self.moved.remove(&id);
                self.owner
                    .remove_placement(&self.canvas_id, &id)
                    .expect("in-memory card");
                if self.selected.as_ref() == Some(&id) {
                    self.selected = None;
                }
            }
            if self.open_machine().is_none() {
                self.view = View::Fleet;
            }
            self.lay_out();
        }
        if previewing {
            self.toggle_preview(cx);
        } else {
            self.relight();
            cx.notify();
        }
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
            let runs: Vec<&Run> = fleet.runs_on(&machine.id).collect();
            let block = (runs.len() as f32 * (RUN_HEIGHT + RUN_ROW_GAP) - RUN_ROW_GAP).max(0.0);
            // More runs than fit beside one machine push it down, clear of the runs above.
            top += (runs_below - (top + port - block * 0.5)).max(0.0);
            self.place(
                Subject::Machine(machine.id.clone()),
                PlacementTarget::Machine {
                    resource_id: machine.id.clone(),
                    label: machine.name.clone(),
                },
                CanvasPoint::new(machines_x, top),
            );
            if best.is_some_and(|best| best.id == machine.id) {
                queue_y = top + port - NEXT_JOB_PORT;
            }
            let mut run_y = top + port - block * 0.5;
            for run in runs {
                self.place(
                    Subject::Run(run.id.clone()),
                    PlacementTarget::ActiveRun {
                        run_id: run.id.clone(),
                        thread_title: run.title.clone(),
                    },
                    CanvasPoint::new(runs_x, run_y),
                );
                let assigned = self.connections().iter().any(|wire| {
                    matches!(&wire.to, ConnectionTarget::WorkAssignment { work_id } if *work_id == run.id)
                });
                if !assigned {
                    self.wire(
                        RelationshipKind::AssignedTo,
                        ConnectionEndpoint::MachineNode {
                            resource_id: machine.id.clone(),
                        },
                        ConnectionTarget::WorkAssignment {
                            work_id: run.id.clone(),
                        },
                    );
                }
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
        if let Some(id) = self.placement_of(subject.clone()).cloned() {
            let current = self
                .owner
                .canvas(&self.canvas_id)
                .unwrap()
                .placements
                .iter()
                .find(|p| p.placement_id == id)
                .unwrap();
            let position = if self.moved.contains(&id) {
                current.position
            } else {
                position
            };
            if current.position != position || current.target != target {
                self.owner
                    .update_external_reference(&self.canvas_id, &id, target, position)
                    .expect("same reference");
            }
            return;
        }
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

    pub fn history(&self) -> Option<&History> {
        self.history.as_ref().filter(|_| self.in_history)
    }

    pub fn show_history(&mut self, show: bool, cx: &mut Context<Self>) {
        if show == self.in_history || self.fleet.origin != Origin::Synthetic {
            return;
        }
        self.clear_preview();
        if show && self.history.is_none() {
            let canvas = self.owner.canvas(&self.canvas_id).unwrap().clone();
            self.history = Some(History::project(canvas, &self.fleet, &mut self.owner));
        }
        if !show
            && let Some(entry) = self
                .selected
                .as_ref()
                .and_then(|id| self.history()?.groups.get(id))
        {
            self.selected = self
                .placement_of(Subject::Run(entry.checkouts[0].run.into()))
                .cloned();
        }
        self.in_history = show;
        self.open(View::Fleet, cx);
    }

    /// Priority order for repeated visits. An offline machine represents its
    /// silent runs once, rather than reporting a new blocker for each one.
    pub fn attention(&self) -> Vec<View> {
        let mut machines: Vec<_> = self
            .fleet
            .machines
            .iter()
            .filter(|m| m.strain().is_some())
            .collect();
        machines.sort_by_key(|m| std::cmp::Reverse(m.health().level));
        machines
            .into_iter()
            .map(|m| View::Machine(m.id.clone()))
            .chain(
                self.fleet
                    .runs
                    .iter()
                    .filter(|r| r.state == RunState::NeedsYou)
                    .map(|r| View::Run(r.id.clone())),
            )
            .chain(
                self.fleet
                    .machines
                    .iter()
                    .filter(|m| !m.is_online())
                    .map(|m| View::Machine(m.id.clone())),
            )
            .collect()
    }

    pub fn next_attention(&mut self, cx: &mut Context<Self>) {
        let items = self.attention();
        if !items.is_empty() {
            let ix = items
                .iter()
                .position(|v| v == &self.view)
                .map_or(0, |ix| (ix + 1) % items.len());
            self.open(items[ix].clone(), cx);
        }
    }

    pub fn subject(&self, placement_id: &PlacementId) -> Option<Subject> {
        self.subjects.get(placement_id).cloned()
    }

    pub fn placement_of(&self, subject: Subject) -> Option<&PlacementId> {
        self.subjects
            .iter()
            .find(|(_, candidate)| **candidate == subject)
            .map(|(placement_id, _)| placement_id)
    }

    pub fn view(&self) -> View {
        self.view.clone()
    }

    pub const fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// The machine being looked at, directly or through one of its runs.
    pub fn open_machine(&self) -> Option<&Machine> {
        match &self.view {
            View::Fleet => None,
            View::Machine(id) => self.fleet.machine(id),
            View::Run(id) => self.fleet.machine(&self.fleet.run(id)?.machine),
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
        let machine = self.fleet.machine(&run.machine)?;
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
            Subject::Run(id) => self.fleet.run(&id).is_none_or(|run| run.machine != open.id),
        }
    }

    pub fn open(&mut self, view: View, cx: &mut Context<Self>) {
        let subject = match &view {
            View::Fleet => None,
            View::Machine(id) => Some(Subject::Machine(id.clone())),
            View::Run(id) => Some(Subject::Run(id.clone())),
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
        match &self.view {
            View::Run(_) if self.in_history => self.open(View::Fleet, cx),
            View::Run(id) => {
                let machine = self.fleet.run(id).map(|run| run.machine.clone());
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

    /// Change the what-if without changing the queue or dispatching work.
    pub fn select_job(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.fleet.queue.len() {
            return;
        }
        self.selected_job = ix;
        self.clear_preview();
        self.toggle_preview(cx);
    }

    /// Compare the selected job with every machine and draw where it would go. Nothing leaves this
    /// process: the only change is one connection on this in-memory canvas.
    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.clear_preview();
        } else if let Some(job) = self.fleet.queue.get(self.selected_job).cloned() {
            let machine = best_place(&self.fleet.machines, &job).map(|machine| machine.id.clone());
            let connection = machine
                .clone()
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
        if let Some(history) = self.history() {
            return &history.canvas.connections;
        }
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
                        if run.is_some_and(|run| self.recedes(Subject::Run(run.id.clone()))) {
                            Light::Receding
                        } else if run.is_some_and(|run| self.is_behind_strain(run)) {
                            Light::Strained
                        } else {
                            Light::Idle
                        }
                    }
                    _ if self.in_history => match &connection.from {
                        ConnectionEndpoint::ActiveRunNode { run_id }
                            if self
                                .fleet
                                .run(run_id)
                                .is_some_and(|r| self.is_behind_strain(r)) =>
                        {
                            Light::Strained
                        }
                        _ => Light::Idle,
                    },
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
    fn owner<'a>(&'a self, _: &'a App) -> &'a GraphOwner {
        &self.owner
    }

    fn active_canvas_id(&self, _: &App) -> Option<CanvasId> {
        Some(self.canvas_id.clone())
    }

    fn display_canvas<'a>(&'a self, id: &CanvasId, _: &'a App) -> Option<&'a CanvasRecord> {
        if let Some(history) = self.history().filter(|h| h.canvas.canvas_id == *id) {
            Some(&history.canvas)
        } else {
            self.owner.canvas(id)
        }
    }

    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        // History has no queue. Remember its selection for Machines without
        // giving an invisible card keyboard focus or activation in History.
        self.selected
            .as_ref()
            .filter(|id| !self.in_history || self.subjects.get(*id) != Some(&Subject::Queue))
            .cloned()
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
            None => {
                if let Some(branch) = self.history().and_then(|h| h.groups.get(placement_id)) {
                    self.open(View::Run(branch.checkouts[0].run.into()), cx);
                }
            }
        }
    }

    fn placement_tone(&self, placement_id: &PlacementId, _: &App) -> NodeTone {
        let is_strained = match self.subject(placement_id) {
            Some(Subject::Machine(id)) => self
                .fleet
                .machine(&id)
                .is_some_and(|machine| machine.health().is_strained()),
            Some(Subject::Run(id)) => self
                .fleet
                .run(&id)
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
            Subject::Machine(id) => self.fleet.machine(&id)?.health().level,
            _ => Some(Level::Strained),
        };
        Some(level_color(level, cx))
    }

    fn node_size_hint(&self, placement: &CanvasPlacement, _: &App) -> Option<MeasuredNodeSize> {
        if self.in_history {
            return Some(History::size(&placement.target));
        }
        let (width, height) = match self.subject(&placement.placement_id)? {
            Subject::Queue => (QUEUE_WIDTH, QUEUE_HEIGHT),
            Subject::Machine(id) if self.fleet.machine(&id)?.is_online() => {
                (MACHINE_WIDTH, MACHINE_HEIGHT)
            }
            Subject::Machine(_) => (MACHINE_WIDTH, OFFLINE_HEIGHT),
            Subject::Run(_) => (RUN_WIDTH, RUN_HEIGHT),
        };
        Some(MeasuredNodeSize { width, height })
    }

    fn captions(&self, _: &App) -> Vec<CanvasCaption> {
        if self.in_history {
            return History::captions();
        }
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
        if self.in_history {
            if let Some(node) = self.history.as_mut().and_then(|history| {
                history
                    .canvas
                    .placements
                    .iter_mut()
                    .find(|p| p.placement_id == *placement_id)
            }) {
                node.position = position;
                cx.notify();
            }
            return;
        }
        // Only the drawing moves. A rejected move leaves the card where it was.
        if self
            .owner
            .move_placement(canvas_id, placement_id, position)
            .is_ok()
        {
            self.moved.insert(placement_id.clone());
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
        _: &GraphOwner,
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

    fn decoration(&self, connection: &GraphConnection, _: &GraphOwner, _: &App) -> EdgeDecoration {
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
