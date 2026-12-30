//! Connects the fleet to the graph: which card stands for what, how they are wired, what is open,
//! and the placement preview.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use gpui_graph::{
    CanvasId, CanvasPlacement, CanvasPoint, CanvasRecord, CanvasRect, ConnectionEndpoint,
    ConnectionId, ConnectionTarget, DependencyAvailability, GraphConnection, GraphOwner,
    MeasuredNodeSize, OperationRegistry, PlacementId, PlacementTarget, RelationshipKind,
};
use gpui_graph_canvas::{
    CanvasCaption, CanvasPalette, EdgeDecoration, EdgeEmphasis, EdgeLabelPolicy,
    EdgePresentationStyle, EdgePresenter, ExternalStatus, GraphCanvasHost, HostNodeRenderArgs,
    NodeMenu, NodeTone,
};
use gpui_kit::assets::IconName;
use gpui_kit::{AnyElement, App, Context, Hsla, Window};

use crate::app::{FitFleet, OpenMachine, ToggleBuildQueue};
use crate::builds::BuildQueue;
use crate::cards::{NEXT_JOB_PORT, QUEUE_HEIGHT, QUEUE_WIDTH, RUN_HEIGHT, RUN_WIDTH, queue_height};
use crate::history::{BRANCHES, Branch, Checkout, History};
use crate::look::{level_color, strained};
use crate::machine::{self, Lift};
use crate::queues::Queues;
use crate::settings::{self, OpenSettings};
use crate::shelf::{BUILD_HEIGHT, BUILD_WIDTH, LEAD, beside_others, nearest_room};
use crate::telemetry::{
    Fleet, Job, Kind, Level, Machine, Origin, Run, RunState, Strain, best_place,
};

const QUEUE_ID: &str = "queue";
/// Far beyond what can be told apart, and within what one canvas holds next to the machines.
pub const MOST_RUNS: usize = 1500;
pub const MOST_MACHINES: usize = 500;
/// Clear of the margin the graph keeps around its origin, so no card is moved.
const ORIGIN: f32 = 48.0;
const QUEUE_GAP: f32 = 109.0;
const RUN_GAP: f32 = 72.0;
const MACHINES_X: f32 = ORIGIN + QUEUE_WIDTH + QUEUE_GAP;
const MACHINES_MIDDLE: f32 = MACHINES_X + machine::WIDTH * 0.5;
/// From the middle of a machine to its runs.
const TO_RUNS: f32 = 172.0;
const RUNS_X: f32 = MACHINES_MIDDLE + TO_RUNS;
/// From one column of runs to the next, when a machine has more than fit beside it.
const COLUMN: f32 = RUN_WIDTH + RUN_GAP;
const ROW_GAP: f32 = 20.0;
/// Space between runs on the same machine, the least the graph allows between any two cards.
pub const RUN_ROW_GAP: f32 = 14.0;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    Queue,
    Machine(String),
    Run(String),
    /// A build in the open queue of the machine it names first.
    Build(String, String),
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
    /// Beside the build queue that is lit up.
    Beside,
    /// Between a machine and a build in its queue.
    Queued,
    /// The same, for the queue that is lit up.
    Lit,
}

#[derive(Debug, Clone, Default)]
struct Wire {
    light: Light,
    corners: Vec<CanvasPoint>,
}

type Lights = Arc<RwLock<BTreeMap<ConnectionId, Wire>>>;

pub struct FleetHost {
    pub fleet: Fleet,
    owner: GraphOwner,
    canvas_id: CanvasId,
    subjects: BTreeMap<PlacementId, Subject>,
    /// The same the other way round.
    cards: BTreeMap<Subject, PlacementId>,
    moved: BTreeSet<PlacementId>,
    selected: Option<PlacementId>,
    view: View,
    /// The queued job someone chose. The first one in the queue stands in until then.
    chosen_job: Option<String>,
    history: Option<History>,
    in_history: bool,
    /// Recorded checkouts of the sample fleet.
    pub branches: Vec<Branch>,
    /// The run last chosen, which is where a branch leads back to.
    last_run: Option<String>,
    preview: Option<Preview>,
    /// The runs behind a strain, worked out once for each fleet.
    strained_runs: BTreeMap<String, Strain>,
    queues: Queues,
    /// The machine whose queue was last opened or chosen from.
    queue_in_hand: Option<String>,
    /// The canvas with the open build queues on it, while there are any.
    drawing: Option<CanvasRecord>,
    lights: Lights,
    /// The machine under the pointer.
    pointed_at: Option<String>,
    /// The machines whose moving part is out, or on its way.
    lifts: BTreeMap<String, Lift>,
    /// Counts everything but moves.
    looks: u64,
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
            cards: BTreeMap::new(),
            moved: BTreeSet::new(),
            selected: None,
            view: View::Fleet,
            chosen_job: None,
            history: None,
            in_history: false,
            branches: BRANCHES.to_vec(),
            last_run: None,
            preview: None,
            strained_runs: BTreeMap::new(),
            queues: Queues::default(),
            queue_in_hand: None,
            drawing: None,
            lights: Lights::default(),
            pointed_at: None,
            lifts: BTreeMap::new(),
            looks: 0,
        };
        host.fleet.runs.truncate(MOST_RUNS);
        host.judge();
        host.arrange_afresh();
        host.relight();
        host
    }

    /// Something other than a place changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.looks += 1;
        cx.notify();
    }

    fn judge(&mut self) {
        let fleet = &self.fleet;
        self.strained_runs = fleet
            .machines
            .iter()
            .filter_map(|machine| fleet.run_behind_strain(machine))
            .map(|(run, strain)| (run.id.clone(), strain))
            .collect();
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
                .any(|(a, b)| a.id != b.id || a.kind != b.kind || a.name != b.name)
            || fleet
                .runs
                .iter()
                .zip(&self.fleet.runs)
                .any(|(a, b)| a.id != b.id || a.machine != b.machine || a.title != b.title);

        let rehomed: BTreeSet<_> = fleet
            .runs
            .iter()
            .filter(|run| {
                self.fleet
                    .run(&run.id)
                    .is_some_and(|old| old.machine != run.machine)
            })
            .map(|run| run.id.clone())
            .collect();
        // There is no arrangement to remember yet when none of these machines was here before, or
        // when one answers for the first time and nobody has chosen or moved anything.
        let known = |machine: &Machine| self.fleet.machine(&machine.id);
        let untouched =
            self.moved.is_empty() && self.selected.is_none() && self.view == View::Fleet;
        let starting = fleet.machines.iter().all(|m| known(m).is_none())
            || untouched
                && fleet
                    .machines
                    .iter()
                    .any(|m| m.cores > 0 && known(m).is_some_and(|old| old.cores == 0));

        let previewed = self.preview.as_ref().map(|preview| preview.job.id.clone());
        self.clear_preview();
        let kinds: BTreeMap<String, Kind> = self
            .fleet
            .machines
            .iter()
            .map(|machine| (machine.id.clone(), machine.kind))
            .collect();
        // Held by its machine, in case the build itself is gone afterwards.
        let chosen_build = self
            .selected
            .as_ref()
            .and_then(|id| Some((id.clone(), self.queues.build(id)?.0.to_owned())));
        self.fleet = fleet;
        self.fleet.runs.truncate(MOST_RUNS);
        self.judge();
        self.pointed_at = self
            .pointed_at
            .take()
            .filter(|id| self.fleet.machine(id).is_some());
        let fleet = &self.fleet;
        self.lifts.retain(|id, _| fleet.machine(id).is_some());
        let waits = |id: &String| self.fleet.queue.iter().any(|job| job.id == *id);
        self.chosen_job = self.chosen_job.take().filter(waits);
        let previewed = previewed.filter(waits);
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
                    Subject::Queue | Subject::Build(..) => false,
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in removed {
                if let Some(subject) = self.subjects.remove(&id) {
                    self.cards.remove(&subject);
                }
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
            if starting {
                self.arrange_afresh();
            } else {
                self.make_room(&rehomed, &kinds);
            }
        }
        self.arrange_queues();
        if let Some((id, machine)) = chosen_build
            && self.queues.build(&id).is_none()
        {
            self.selected = self.placement_of(Subject::Machine(machine)).cloned();
        }
        // The same job is compared again. When it has left, no other job takes its place.
        if let Some(id) = previewed {
            self.preview_job(&id);
        }
        self.relight();
        self.changed(cx);
    }

    /// Queue, machines and runs in three columns, as if nobody had seen the fleet before. Runs are
    /// centred on the machine they live on, so a single run is reached by a straight line.
    fn arrange_afresh(&mut self) {
        let mut top = ORIGIN;
        let mut runs_below = ORIGIN;
        let mut queue_y = 0.0;
        let fleet = self.fleet.clone();
        let best = fleet
            .queue
            .first()
            .and_then(|job| best_place(&fleet.machines, job));
        for machine in &fleet.machines {
            let port = machine::port(machine.kind);
            let runs: Vec<&Run> = fleet.runs_on(&machine.id).collect();
            let block = (runs.len() as f32 * (RUN_HEIGHT + RUN_ROW_GAP) - RUN_ROW_GAP).max(0.0);
            // More runs than fit beside one machine push it down, clear of the runs above.
            top += (runs_below - (top + port - block * 0.5)).max(0.0);
            let middle = CanvasPoint::new(MACHINES_MIDDLE, top + port);
            self.place_machine(machine, machine::around(machine.kind, middle));
            if best.is_some_and(|best| best.id == machine.id) {
                queue_y = top + port - NEXT_JOB_PORT;
            }
            let mut run_y = top + port - block * 0.5;
            for run in runs {
                self.place_run(run, CanvasPoint::new(RUNS_X, run_y));
                run_y += RUN_HEIGHT + RUN_ROW_GAP;
            }
            if block > 0.0 {
                runs_below = run_y;
            }
            top += machine::size(machine.kind).height + ROW_GAP;
        }
        if self
            .placement_of(Subject::Queue)
            .is_none_or(|id| !self.moved.contains(id))
        {
            self.place(
                Subject::Queue,
                PlacementTarget::ActiveRun {
                    run_id: QUEUE_ID.into(),
                    thread_title: "Queue".into(),
                },
                CanvasPoint::new(ORIGIN, queue_y),
            );
        }
    }

    /// Find room for what is new. Every card that is already there stays exactly where it is.
    /// `rehomed` are runs that now live on another machine, which go to stand beside it. `kinds` is
    /// what each machine was until now.
    fn make_room(&mut self, rehomed: &BTreeSet<String>, kinds: &BTreeMap<String, Kind>) {
        self.swap_devices(kinds);
        let fleet = self.fleet.clone();
        for machine in &fleet.machines {
            let known = self.position_of(Subject::Machine(machine.id.clone()));
            let position = known.unwrap_or_else(|| {
                let below = fleet
                    .machines
                    .iter()
                    .filter_map(|other| {
                        let at = self.position_of(Subject::Machine(other.id.clone()))?;
                        Some(machine::space(other.kind, at).bottom() + ROW_GAP)
                    })
                    .fold(ORIGIN, f32::max);
                let size = machine::size(machine.kind);
                let x = MACHINES_MIDDLE - size.width * 0.5;
                let wanted = CanvasRect::new(x, below, size.width, size.height);
                nearest_room(wanted, &self.occupied(None), COLUMN)
            });
            self.place_machine(machine, position);
        }
        for run in &fleet.runs {
            let subject = Subject::Run(run.id.clone());
            let stays = !rehomed.contains(&run.id)
                || self
                    .placement_of(subject.clone())
                    .is_some_and(|id| self.moved.contains(id));
            let known = self.position_of(subject.clone()).filter(|_| stays);
            let position = known.unwrap_or_else(|| self.room_beside_machine(run, &subject));
            self.place_run(run, position);
        }
    }

    /// Another device takes its place around the same middle, so that its wires stay level. One that
    /// is now too big for the gap goes to the nearest one in its column, with its runs and queue.
    fn swap_devices(&mut self, kinds: &BTreeMap<String, Kind>) {
        let fleet = self.fleet.clone();
        let mut swapped = Vec::new();
        // All of them first. What has become smaller makes room for what has grown.
        for machine in &fleet.machines {
            let subject = Subject::Machine(machine.id.clone());
            if let Some(was) = kinds.get(&machine.id).filter(|was| **was != machine.kind)
                && let Some(at) = self.position_of(subject.clone())
            {
                let at = machine::around(machine.kind, machine::middle(*was, at));
                self.place_machine(machine, at);
                swapped.push((machine, subject));
            }
        }
        for (machine, subject) in swapped {
            let from = self.position_of(subject.clone()).expect("just placed");
            // Queues find their own way around the cards afterwards.
            let taken = self.cards(|other| *other != subject);
            // No column aside is near enough.
            let to = nearest_room(machine::space(machine.kind, from), &taken, f32::MAX);
            if to == from {
                continue;
            }
            let before = self.reach_of_machine(&machine.id);
            self.place_machine(machine, to);
            if let (Some(before), Some(after)) = (before, self.reach_of_machine(&machine.id)) {
                self.queues.carry(&machine.id, &before, &after);
            }
            let along: Vec<_> = fleet
                .runs_on(&machine.id)
                .filter_map(|run| {
                    let subject = Subject::Run(run.id.clone());
                    let card = self.placement_of(subject.clone())?;
                    let at = self.position_of(subject.clone())?;
                    (!self.moved.contains(card)).then_some((run, subject, at))
                })
                .collect();
            let mut taken = self.cards(|other| !along.iter().any(|(_, run, _)| run == other));
            for (run, subject, at) in along {
                let at = CanvasPoint::new(at.x, at.y + to.y - from.y);
                let at = nearest_room(self.space_of(&subject, at), &taken, COLUMN);
                taken.push(self.space_of(&subject, at));
                self.place_run(run, at);
            }
        }
    }

    fn room_beside_machine(&self, run: &Run, subject: &Subject) -> CanvasPoint {
        let at = self
            .position_of(Subject::Machine(run.machine.clone()))
            .unwrap_or_default();
        let middle = machine::middle(self.kind_of(&run.machine), at);
        let x = middle.x + TO_RUNS;
        // Below the runs already there, or level with the machine when it is the first.
        let others: BTreeSet<&str> = self
            .fleet
            .runs_on(&run.machine)
            .map(|other| other.id.as_str())
            .filter(|other| *other != run.id)
            .collect();
        let below = self
            .base()
            .placements
            .iter()
            .filter(|card| {
                matches!(self.subjects.get(&card.placement_id),
                    Some(Subject::Run(id)) if others.contains(id.as_str()))
            })
            .map(|card| card.position)
            .filter(|other| (other.x - x).abs() < 1.0)
            .map(|other| other.y + RUN_HEIGHT + RUN_ROW_GAP)
            .reduce(f32::max);
        let y = below.unwrap_or(middle.y - RUN_HEIGHT * 0.5);
        nearest_room(
            CanvasRect::new(x, y, RUN_WIDTH, RUN_HEIGHT),
            &self.occupied(Some(subject)),
            COLUMN,
        )
    }

    /// The space every card has to itself, for the ones that are `wanted`.
    fn cards(&self, wanted: impl Fn(&Subject) -> bool) -> Vec<CanvasRect> {
        self.base()
            .placements
            .iter()
            .filter_map(|placement| {
                let subject = self.subjects.get(&placement.placement_id)?;
                wanted(subject).then(|| self.space_of(subject, placement.position))
            })
            .collect()
    }

    /// The space that is taken by cards, apart from `except`, and by open queues.
    fn occupied(&self, except: Option<&Subject>) -> Vec<CanvasRect> {
        let mut taken = self.cards(|subject| Some(subject) != except);
        let queues = &self.queues;
        taken.extend(queues.footprints(|machine| self.reach_of_machine(machine)));
        taken
    }

    fn kind_of(&self, machine: &str) -> Kind {
        self.fleet
            .machine(machine)
            .map_or(Kind::Server, |machine| machine.kind)
    }

    /// Where a queue leaves a machine: halfway down is where its wires are.
    fn reach_of_machine(&self, machine: &str) -> Option<CanvasRect> {
        let at = self.position_of(Subject::Machine(machine.into()))?;
        let kind = self.fleet.machine(machine)?.kind;
        let height = machine::port(kind) * 2.0;
        Some(CanvasRect::new(at.x, at.y, machine::WIDTH, height))
    }

    /// Give every open queue the builds it has now, and room that is still free.
    fn arrange_queues(&mut self) {
        let mut queues = std::mem::take(&mut self.queues);
        let cards: Vec<(Subject, CanvasRect)> = self
            .base()
            .placements
            .iter()
            .filter_map(|placement| {
                let subject = self.subjects.get(&placement.placement_id)?;
                Some((subject.clone(), self.space_of(subject, placement.position)))
            })
            .collect();
        let of_machine = |machine: &str, subject: &Subject| matches!(subject, Subject::Machine(id) if id == machine);
        queues.arrange(
            &self.fleet.builds,
            |machine| {
                let space = self.reach_of_machine(machine)?;
                // Rows of machines that stand in their column start level, past the runs.
                let aligned = if space.right() <= RUNS_X {
                    RUNS_X + RUN_WIDTH + LEAD
                } else {
                    0.0
                };
                Some((space, aligned))
            },
            |machine| {
                cards
                    .iter()
                    .filter(|(subject, _)| !of_machine(machine, subject))
                    .map(|(_, space)| *space)
                    .collect()
            },
        );
        self.queues = queues;
    }

    /// Show the builds waiting for a machine, or put them away again.
    pub fn toggle_queue(&mut self, machine: &str, cx: &mut Context<Self>) {
        if self.in_history || self.fleet.machine(machine).is_none() {
            return;
        }
        if self.queues.is_open(machine) {
            let inside = self
                .selected
                .as_ref()
                .and_then(|id| self.queues.build(id))
                .is_some_and(|(owner, _)| owner == machine);
            if inside {
                self.selected = self.placement_of(Subject::Machine(machine.into())).cloned();
            }
            self.queues.close(machine);
        } else {
            self.queues.open(machine);
            self.queue_in_hand = Some(machine.into());
            self.arrange_queues();
        }
        self.relight();
        self.changed(cx);
    }

    /// The machine a command about "this machine" means.
    pub fn machine_in_hand(&self) -> Option<String> {
        match self.selected.as_ref().and_then(|id| self.subject(id)) {
            Some(Subject::Machine(id) | Subject::Build(id, _)) => Some(id),
            Some(Subject::Run(id)) => Some(self.fleet.run(&id)?.machine.clone()),
            _ => self.open_machine().map(|machine| machine.id.clone()),
        }
    }

    pub fn open_queues(&self) -> Vec<String> {
        self.queues.machines().map(str::to_owned).collect()
    }

    /// The machine whose open queue has the attention.
    pub fn queue_in_hand(&self) -> Option<&str> {
        self.queue_in_hand
            .as_deref()
            .filter(|machine| self.queues.is_open(machine))
            .or_else(|| self.queues.machines().next_back())
    }

    /// The build queue a machine's card stands in front of, while it is open.
    pub fn open_queue(&self, machine: &str) -> Option<&BuildQueue> {
        self.queues
            .is_open(machine)
            .then(|| self.fleet.builds_on(machine))
    }

    /// The open machines with the first `most` builds of each.
    pub fn queues_span(&self, most: usize) -> Option<CanvasRect> {
        self.queues
            .machines()
            .filter_map(|machine| {
                let subject = Subject::Machine(machine.into());
                let at = self.position_of(subject.clone())?;
                Some(self.space_of(&subject, at))
            })
            .chain(self.queues.heads(most))
            .reduce(|a, b| a.union(&b))
    }

    pub fn is_moving(&self) -> bool {
        let wanted = self.lifted();
        self.queues.is_moving()
            || self.lifts.keys().any(|id| !wanted.contains(id.as_str()))
            || wanted.iter().any(|id| self.lift_of(id) != Lift::UP)
    }

    /// The machines with a part that is on its way.
    pub fn machines_in_motion(&self) -> BTreeSet<String> {
        let mut all = self.lifts.clone();
        all.retain(|_, lift| *lift != Lift::UP);
        all.into_keys().collect()
    }

    pub fn point_at(&mut self, machine: &str, inside: bool, cx: &mut Context<Self>) {
        let pointed_at = if inside {
            Some(machine.to_owned())
        } else {
            // The next machine may have been reached before this one was left.
            self.pointed_at.clone().filter(|other| other != machine)
        };
        if pointed_at != self.pointed_at {
            self.pointed_at = pointed_at;
            cx.notify();
        }
    }

    /// The machines that show their moving part: pointed at, chosen, with the queue in hand, or best
    /// for the job that is previewed.
    fn lifted(&self) -> BTreeSet<&str> {
        let chosen = match self.selected.as_ref().and_then(|id| self.subjects.get(id)) {
            Some(Subject::Machine(id)) => Some(id.as_str()),
            _ => None,
        };
        let best = self.preview.as_ref().and_then(|p| p.machine.as_deref());
        [
            self.pointed_at.as_deref(),
            chosen,
            self.queue_in_hand(),
            best,
        ]
        .into_iter()
        .flatten()
        .filter(|id| self.fleet.machine(id).is_some())
        .collect()
    }

    pub fn lift_of(&self, machine: &str) -> Lift {
        self.lifts.get(machine).copied().unwrap_or(Lift::DOWN)
    }

    pub fn advance(&mut self, seconds: f32, cx: &mut Context<Self>) {
        if !self.is_moving() {
            return;
        }
        let wanted: BTreeSet<String> = self.lifted().into_iter().map(str::to_owned).collect();
        for id in &wanted {
            let lift = self.lifts.entry(id.clone()).or_default();
            *lift = lift.towards(Lift::UP, seconds);
        }
        self.lifts.retain(|id, lift| {
            if !wanted.contains(id) {
                *lift = lift.towards(Lift::DOWN, seconds);
            }
            *lift != Lift::DOWN
        });
        if self.queues.is_moving() {
            self.queues.advance(seconds);
            self.relight();
        }
        cx.notify();
    }

    fn space_of(&self, subject: &Subject, at: CanvasPoint) -> CanvasRect {
        let (width, height) = match subject {
            Subject::Machine(id) => return machine::space(self.kind_of(id), at),
            Subject::Run(_) => (RUN_WIDTH, RUN_HEIGHT),
            Subject::Queue => (QUEUE_WIDTH, queue_height(self.fleet.queue.len())),
            Subject::Build(..) => (BUILD_WIDTH, BUILD_HEIGHT),
        };
        CanvasRect::new(at.x, at.y, width, height)
    }

    fn position_of(&self, subject: Subject) -> Option<CanvasPoint> {
        let id = self.placement_of(subject)?;
        self.base()
            .placements
            .iter()
            .find(|placement| placement.placement_id == *id)
            .map(|placement| placement.position)
    }

    /// The fleet's own canvas, without anything drawn over it.
    fn base(&self) -> &CanvasRecord {
        self.owner
            .canvas(&self.canvas_id)
            .expect("the fleet's canvas lives as long as its host")
    }

    fn place_machine(&mut self, machine: &Machine, position: CanvasPoint) {
        self.place(
            Subject::Machine(machine.id.clone()),
            PlacementTarget::Machine {
                resource_id: machine.id.clone(),
                label: machine.name.clone(),
            },
            position,
        );
    }

    /// Place a run and wire it to its machine, which is placed already.
    fn place_run(&mut self, run: &Run, position: CanvasPoint) {
        self.place(
            Subject::Run(run.id.clone()),
            PlacementTarget::ActiveRun {
                run_id: run.id.clone(),
                thread_title: run.title.clone(),
            },
            position,
        );
        let assigned = self.base().connections.iter().any(
            |wire| matches!(&wire.to, ConnectionTarget::WorkAssignment { work_id } if *work_id == run.id),
        );
        if !assigned {
            self.wire(
                RelationshipKind::AssignedTo,
                ConnectionEndpoint::MachineNode {
                    resource_id: run.machine.clone(),
                },
                ConnectionTarget::WorkAssignment {
                    work_id: run.id.clone(),
                },
            );
        }
    }

    fn place(&mut self, subject: Subject, target: PlacementTarget, position: CanvasPoint) {
        let Some(id) = self.placement_of(subject.clone()).cloned() else {
            let placement_id = self
                .owner
                .place_external_reference(&self.canvas_id, target, position)
                .expect("a fleet fits on one canvas");
            self.cards.insert(subject.clone(), placement_id.clone());
            self.subjects.insert(placement_id, subject);
            return;
        };
        let unchanged = self.base().placements.iter().any(|placement| {
            placement.placement_id == id
                && placement.position == position
                && placement.target == target
        });
        if !unchanged {
            self.owner
                .update_external_reference(&self.canvas_id, &id, target, position)
                .expect("same reference");
        }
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
            self.history = Some(History::project(
                canvas,
                &self.fleet,
                &self.branches,
                &mut self.owner,
            ));
        }
        if !show && let Some(branch) = self.selected.as_ref().and_then(|id| self.branch(id)) {
            self.selected = self
                .run_behind(&branch)
                .and_then(|run| self.placement_of(Subject::Run(run.into())))
                .cloned();
        }
        self.in_history = show;
        self.open(View::Fleet, cx);
    }

    pub fn branch(&self, placement_id: &PlacementId) -> Option<Branch> {
        self.history()?.groups.get(placement_id).copied()
    }

    pub fn checkout(&self, run: &str) -> Option<(Branch, &'static Checkout)> {
        self.branches
            .iter()
            .find_map(|branch| Some((*branch, branch.checkout(run)?)))
    }

    /// The run a branch leads to: the one it was reached from, or else the only one whose commit is
    /// known. The order the checkouts happen to be recorded in never decides.
    pub fn run_behind(&self, branch: &Branch) -> Option<&'static str> {
        let present = || {
            branch
                .checkouts
                .iter()
                .filter(|entry| self.fleet.run(entry.run).is_some())
        };
        let last = self.last_run.as_deref();
        let mut verified = present().filter(|entry| entry.commit.is_some());
        present()
            .find(|entry| Some(entry.run) == last)
            .or(verified.next().filter(|_| verified.next().is_none()))
            .or(present().min_by_key(|entry| entry.run))
            .map(|entry| entry.run)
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
        self.subjects.get(placement_id).cloned().or_else(|| {
            let (machine, build) = self.queues.build(placement_id)?;
            Some(Subject::Build(machine.into(), build.id.clone()))
        })
    }

    pub fn queue(&self) -> &Queues {
        &self.queues
    }

    pub fn placement_of(&self, subject: Subject) -> Option<&PlacementId> {
        self.cards.get(&subject)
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
        self.strained_runs.get(&run.id).copied()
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
            Subject::Machine(id) | Subject::Build(id, _) => id != open.id,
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
        if let View::Run(run) = &view {
            self.last_run = Some(run.clone());
        }
        self.view = view;
        self.relight();
        self.changed(cx);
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
                self.changed(cx);
            }
            View::Fleet if !self.in_history => {
                let Some(machine) = self.queue_in_hand().map(str::to_owned) else {
                    return false;
                };
                self.toggle_queue(&machine, cx);
            }
            View::Fleet => return false,
        }
        true
    }

    /// Change the what-if without changing the queue or dispatching work.
    pub fn select_job(&mut self, id: &str, cx: &mut Context<Self>) {
        self.clear_preview();
        self.chosen_job = Some(id.into());
        self.preview_job(id);
        self.relight();
        self.changed(cx);
    }

    /// The job a preview is about, or would be.
    pub fn selected_job(&self) -> Option<&Job> {
        let queue = &self.fleet.queue;
        queue
            .iter()
            .find(|job| Some(&job.id) == self.chosen_job.as_ref())
            .or(queue.first())
    }

    /// Compare the selected job with every machine and draw where it would go. Nothing leaves this
    /// process: the only change is one connection on this in-memory canvas.
    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview.is_some() {
            self.clear_preview();
        } else if let Some(id) = self.selected_job().map(|job| job.id.clone()) {
            self.preview_job(&id);
        }
        self.relight();
        self.changed(cx);
    }

    fn preview_job(&mut self, id: &str) {
        let Some(job) = self.fleet.queue.iter().find(|job| job.id == id).cloned() else {
            return;
        };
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
        &self.drawing.as_ref().unwrap_or(self.base()).connections
    }

    /// Redraw what lies over the canvas and decide how each wire looks.
    fn relight(&mut self) {
        self.drawing = self.queues.draw(self.base());
        let lit = self.queue_in_hand();
        let idle = if lit.is_some() && !self.in_history {
            Light::Beside
        } else {
            Light::Idle
        };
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
                            idle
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
                    ConnectionTarget::Container { placement_id } => {
                        match self.queues.build(placement_id) {
                            Some((machine, _))
                                if self.recedes(Subject::Machine(machine.into())) =>
                            {
                                Light::Receding
                            }
                            Some((machine, _)) if lit == Some(machine) => Light::Lit,
                            Some(_) => Light::Queued,
                            None => Light::Simulated,
                        }
                    }
                    _ => Light::Idle,
                };
                let corners = match &connection.to {
                    ConnectionTarget::Container { placement_id } => {
                        self.queues.corners(placement_id)
                    }
                    _ => None,
                };
                let corners = corners.map_or(Vec::new(), Vec::from);
                (connection.connection_id.clone(), Wire { light, corners })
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
            self.drawing.as_ref().or_else(|| self.owner.canvas(id))
        }
    }

    fn selected_placement_id(&self, _: &App) -> Option<PlacementId> {
        // History has no queue. Remember its selection for Machines without
        // giving an invisible card keyboard focus or activation in History.
        self.selected
            .as_ref()
            .filter(|id| {
                !self.in_history
                    || !matches!(self.subject(id), Some(Subject::Queue | Subject::Build(..)))
            })
            .cloned()
    }

    fn select_placement(&mut self, placement_id: Option<PlacementId>, cx: &mut Context<Self>) {
        if let Some(Subject::Run(run)) = placement_id.as_ref().and_then(|id| self.subject(id)) {
            self.last_run = Some(run);
        }
        if placement_id.is_none() && self.view != View::Fleet {
            // The pane is still about something.
            return;
        }
        if let Some(Subject::Machine(machine) | Subject::Build(machine, _)) =
            placement_id.as_ref().and_then(|id| self.subject(id))
            && self.queues.is_open(&machine)
        {
            self.queue_in_hand = Some(machine);
            self.relight();
        }
        self.selected = placement_id;
        self.changed(cx);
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
            // Everything known about a build is on its card.
            Some(Subject::Build(..)) => {}
            None => {
                if let Some(run) = self.branch(placement_id).and_then(|b| self.run_behind(&b)) {
                    self.open(View::Run(run.into()), cx);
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
            // A run can have any ID a machine's name leads to, so only the queues know their builds.
            PlacementTarget::ActiveRun { run_id, .. }
                if let Some((machine, build)) =
                    self.queues.build(&PlacementId::new(run_id.clone())) =>
            {
                let current = self.fleet.builds_on(machine).is_current();
                current.then(|| build.state_label())
            }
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
            return match self.subject(placement_id)? {
                Subject::Machine(id) | Subject::Build(id, _) => self.glow_of(&id, cx),
                _ => None,
            };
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
            Subject::Machine(id) => return Some(machine::size(self.kind_of(&id))),
            Subject::Run(_) => (RUN_WIDTH, RUN_HEIGHT),
            Subject::Build(..) => (BUILD_WIDTH, BUILD_HEIGHT),
        };
        Some(MeasuredNodeSize { width, height })
    }

    fn looks(&self, _: &App) -> Option<u64> {
        Some(self.looks)
    }

    fn captions(&self, _: &App) -> Vec<CanvasCaption> {
        if self.in_history {
            return History::captions();
        }
        let top = ORIGIN - 24.0;
        vec![
            CanvasCaption::centred("Machines", CanvasPoint::new(MACHINES_MIDDLE, top)),
            CanvasCaption::new("Agent runs", CanvasPoint::new(RUNS_X, top)),
        ]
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
        // A machine takes its queue along. Any other card lets a queue be until it is dropped.
        let with_queue = match self.subject(placement_id) {
            Some(Subject::Machine(id)) if self.queues.is_open(&id) => Some(id),
            _ => None,
        };
        let from = with_queue.as_ref().and_then(|id| self.reach_of_machine(id));
        // Only the drawing moves. A rejected move leaves the card where it was.
        if self
            .owner
            .move_placement(canvas_id, placement_id, position)
            .is_ok()
        {
            self.moved.insert(placement_id.clone());
            if let Some(id) = with_queue
                && let (Some(from), Some(to)) = (from, self.reach_of_machine(&id))
            {
                self.queues.carry(&id, &from, &to);
            }
            self.relight();
            cx.notify();
        }
    }

    fn finish_move(
        &mut self,
        canvas_id: &CanvasId,
        placement_id: &PlacementId,
        cx: &mut Context<Self>,
    ) {
        let Some(subject) = self.subjects.get(placement_id).cloned() else {
            return;
        };
        if self.in_history {
            return;
        }
        if let Some(at) = self.position_of(subject.clone()) {
            let others: Vec<_> = self
                .base()
                .placements
                .iter()
                .filter(|other| other.placement_id != *placement_id)
                .filter_map(|other| {
                    let subject = self.subjects.get(&other.placement_id)?;
                    Some(self.space_of(subject, other.position))
                })
                .collect();
            let free = beside_others(self.space_of(&subject, at), &others);
            if free != at {
                let _ = self.owner.move_placement(canvas_id, placement_id, free);
            }
        }
        self.arrange_queues();
        self.relight();
        cx.notify();
    }

    fn drawn_offset(&self, placement_id: &PlacementId, _: &App) -> CanvasPoint {
        self.queues.offset(placement_id)
    }

    /// A chosen machine has its moving part out, and its name marked.
    fn shows_own_focus(&self, placement_id: &PlacementId, _: &App) -> bool {
        !self.in_history && matches!(self.subject(placement_id), Some(Subject::Machine(_)))
    }

    fn node_menu(&self, placement_id: &PlacementId, _: &App) -> Option<NodeMenu> {
        let Subject::Machine(id) = self.subject(placement_id)? else {
            return None;
        };
        if self.in_history {
            return None;
        }
        let does = if self.queues.is_open(&id) {
            "Hide Build Queue"
        } else {
            "Show Build Queue"
        };
        Some(Rc::new(move |menu, _, _| {
            menu.menu_with_icon(does, IconName::Hammer, Box::new(ToggleBuildQueue))
                .menu_with_icon("Open Machine", IconName::PanelRight, Box::new(OpenMachine))
        }))
    }

    fn plane_menu(&self, _: &App) -> Option<NodeMenu> {
        Some(Rc::new(|menu, _, _| {
            menu.menu("Fit to View", Box::new(FitFleet))
                .separator()
                .menu("Settings…", Box::new(OpenSettings))
        }))
    }

    /// A build stands where its turn is.
    fn is_draggable(&self, placement_id: &PlacementId, _: &App) -> bool {
        !matches!(self.subject(placement_id), Some(Subject::Build(..)))
    }

    fn render_host_node(
        &mut self,
        args: &HostNodeRenderArgs<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.card(args, window, cx)
    }
}

struct FleetWires {
    lights: Lights,
}

impl FleetWires {
    fn light(&self, connection: &GraphConnection) -> Option<Light> {
        let lights = self.lights.read().ok()?;
        lights.get(&connection.connection_id).map(|wire| wire.light)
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
            Light::Lit => settings::highlight(cx).map_or((palette.idle, 1.25), |lit| (lit, 1.5)),
            Light::Beside if settings::highlight(cx).is_some() => (palette.idle.opacity(0.4), 1.25),
            Light::Idle | Light::Beside | Light::Queued => (palette.idle, 1.25),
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
                Light::Strained | Light::Simulated | Light::Lit => EdgeEmphasis::Active,
                Light::Idle | Light::Beside | Light::Queued => EdgeEmphasis::Normal,
                Light::Receding => EdgeEmphasis::Quiet,
            },
            arrow: false,
            label: EdgeLabelPolicy::Hidden,
            ..EdgeDecoration::default()
        }
    }

    fn corners(&self, connection: &GraphConnection) -> Vec<CanvasPoint> {
        self.lights
            .read()
            .ok()
            .and_then(|lights| Some(lights.get(&connection.connection_id)?.corners.clone()))
            .unwrap_or_default()
    }
}
