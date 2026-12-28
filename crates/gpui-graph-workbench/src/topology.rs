//! Named port identity, endpoint resolution, lineage, and stale-impact queries over a
//! [`CanvasRecord`]. Pure and GPUI-independent.
//!
//! A connection names a *port*, not a card. [`EndpointIndex`] keeps that identity while resolving
//! each end to the placement that shows it, including machine and active-run references, and
//! reports an [`EndpointGap`] instead of dropping a link whose endpoint is not on the canvas.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ids::{CanvasId, ConnectionId, PlacementId, PortId, StepId};
use crate::model::{
    CanvasRecord, ConnectionEndpoint, ConnectionTarget, GraphConnection, PlacementTarget,
    ResultFreshness,
};
use crate::owner::WorkbenchOwner;
use crate::types::RelationshipKind;

/// One named attachment point on a placed node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PortKey {
    /// Named input port of an operation step.
    Input(PortId),
    /// Named output port of an operation step.
    Output(PortId),
    /// The single value an object or saved result provides.
    Value,
    /// Ordering-only input of a step ("must finish first").
    Schedule,
    /// Where a container accepts the items it groups.
    Contents,
    /// Where a machine or active run provides capacity or output.
    Provider,
    /// Where an active run or work item accepts an assignment.
    Assignment,
}

impl PortKey {
    pub fn input(port_id: impl Into<String>) -> Self {
        Self::Input(PortId::new(port_id))
    }

    pub fn output(port_id: impl Into<String>) -> Self {
        Self::Output(PortId::new(port_id))
    }

    /// Whether wires arrive at this port (as opposed to leaving it).
    pub const fn is_incoming(&self) -> bool {
        matches!(
            self,
            Self::Input(_) | Self::Schedule | Self::Contents | Self::Assignment
        )
    }
}

/// A specific port on a specific placement.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortRef {
    pub placement_id: PlacementId,
    pub key: PortKey,
}

impl PortRef {
    pub fn new(placement_id: PlacementId, key: PortKey) -> Self {
        Self { placement_id, key }
    }
}

/// Why one end of a connection cannot be drawn on this canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointGap {
    /// Short reader-facing reason, e.g. `Machine builder is not on this canvas`.
    pub reason: String,
}

impl EndpointGap {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

/// Maps canonical targets to the placements that show them on one canvas.
#[derive(Debug, Clone, Default)]
pub struct EndpointIndex {
    placements: BTreeSet<PlacementId>,
    objects: BTreeMap<String, PlacementId>,
    steps: BTreeMap<String, PlacementId>,
    results: BTreeMap<String, PlacementId>,
    machines: BTreeMap<String, PlacementId>,
    runs: BTreeMap<String, PlacementId>,
    work: BTreeMap<String, PlacementId>,
}

impl EndpointIndex {
    pub fn new(canvas: &CanvasRecord) -> Self {
        let mut index = Self::default();
        for placement in &canvas.placements {
            let pid = placement.placement_id.clone();
            index.placements.insert(pid.clone());
            match &placement.target {
                PlacementTarget::Object { object_id } => {
                    index.objects.insert(object_id.as_str().to_string(), pid);
                }
                PlacementTarget::Step { step_id } => {
                    index.steps.insert(step_id.as_str().to_string(), pid);
                }
                PlacementTarget::Result { result_id } => {
                    index.results.insert(result_id.as_str().to_string(), pid);
                }
                PlacementTarget::Machine { resource_id, .. } => {
                    index.machines.insert(resource_id.clone(), pid);
                }
                PlacementTarget::ActiveRun { run_id, .. } => {
                    index.runs.insert(run_id.clone(), pid);
                }
            }
        }
        index
    }

    /// Link a host-reported work item to the placement that represents it, so an assignment can
    /// resolve even when the work is shown as a step rather than an active-run card.
    pub fn link_work(&mut self, work_id: impl Into<String>, placement_id: PlacementId) {
        if self.placements.contains(&placement_id) {
            self.work.insert(work_id.into(), placement_id);
        }
    }

    pub fn source(
        &self,
        endpoint: &ConnectionEndpoint,
        owner: &WorkbenchOwner,
    ) -> Result<PortRef, EndpointGap> {
        match endpoint {
            ConnectionEndpoint::ObjectOutput { object_id } => self
                .objects
                .get(object_id.as_str())
                .map(|pid| PortRef::new(pid.clone(), PortKey::Value))
                .ok_or_else(|| EndpointGap::new("Input is not on this canvas")),
            ConnectionEndpoint::StepOutput { step_id, port_id } => self
                .steps
                .get(step_id.as_str())
                .map(|pid| PortRef::new(pid.clone(), PortKey::Output(port_id.clone())))
                .ok_or_else(|| EndpointGap::new("Step is not on this canvas")),
            ConnectionEndpoint::ResultOutput { result_id } => {
                if let Some(pid) = self.results.get(result_id.as_str()) {
                    return Ok(PortRef::new(pid.clone(), PortKey::Value));
                }
                // A saved result without its own card is shown by the step that produced it.
                owner
                    .result(result_id)
                    .and_then(|result| {
                        let pid = self.steps.get(result.producer_step_id.as_str())?;
                        let step = owner.step(&result.producer_step_id)?;
                        let descriptor = owner.registry().descriptor(&step.kind_id)?;
                        let port = descriptor.outputs.first()?;
                        Some(PortRef::new(
                            pid.clone(),
                            PortKey::Output(port.port_id.clone()),
                        ))
                    })
                    .ok_or_else(|| EndpointGap::new("Saved result is not on this canvas"))
            }
            ConnectionEndpoint::MachineNode { resource_id } => self
                .machines
                .get(resource_id)
                .map(|pid| PortRef::new(pid.clone(), PortKey::Provider))
                .ok_or_else(|| {
                    EndpointGap::new(format!("Machine {resource_id} is not on this canvas"))
                }),
            ConnectionEndpoint::ActiveRunNode { run_id } => self
                .runs
                .get(run_id)
                .map(|pid| PortRef::new(pid.clone(), PortKey::Provider))
                .ok_or_else(|| EndpointGap::new(format!("Run {run_id} is not on this canvas"))),
        }
    }

    pub fn target(&self, target: &ConnectionTarget) -> Result<PortRef, EndpointGap> {
        match target {
            ConnectionTarget::StepInput { step_id, port_id } => self
                .steps
                .get(step_id.as_str())
                .map(|pid| PortRef::new(pid.clone(), PortKey::Input(port_id.clone())))
                .ok_or_else(|| EndpointGap::new("Step is not on this canvas")),
            ConnectionTarget::StepSchedule { step_id } => self
                .steps
                .get(step_id.as_str())
                .map(|pid| PortRef::new(pid.clone(), PortKey::Schedule))
                .ok_or_else(|| EndpointGap::new("Step is not on this canvas")),
            ConnectionTarget::Container { placement_id } => self
                .placements
                .get(placement_id)
                .map(|pid| PortRef::new(pid.clone(), PortKey::Contents))
                .ok_or_else(|| EndpointGap::new("Container is not on this canvas")),
            ConnectionTarget::WorkAssignment { work_id } => self
                .runs
                .get(work_id)
                .or_else(|| self.work.get(work_id))
                .map(|pid| PortRef::new(pid.clone(), PortKey::Assignment))
                .ok_or_else(|| EndpointGap::new(format!("Work {work_id} is not on this canvas"))),
        }
    }
}

/// Everything upstream and downstream of one placement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lineage {
    pub placements: BTreeSet<PlacementId>,
    pub connections: BTreeSet<ConnectionId>,
}

/// Collect the route through `start`: every ancestor and every descendant reachable over
/// connections accepted by `follow`. Siblings that merely share an ancestor are excluded.
pub fn lineage(
    canvas: &CanvasRecord,
    owner: &WorkbenchOwner,
    index: &EndpointIndex,
    start: &PlacementId,
    follow: impl Fn(&GraphConnection) -> bool,
) -> Lineage {
    let edges: Vec<(ConnectionId, PlacementId, PlacementId)> = canvas
        .connections
        .iter()
        .filter(|connection| follow(connection))
        .filter_map(|connection| {
            let from = index.source(&connection.from, owner).ok()?;
            let to = index.target(&connection.to).ok()?;
            Some((
                connection.connection_id.clone(),
                from.placement_id,
                to.placement_id,
            ))
        })
        .collect();

    let mut found = Lineage::default();
    found.placements.insert(start.clone());
    for downstream in [false, true] {
        let mut queue = VecDeque::from([start.clone()]);
        let mut seen = BTreeSet::from([start.clone()]);
        while let Some(current) = queue.pop_front() {
            for (connection_id, from, to) in &edges {
                let (here, next) = if downstream { (from, to) } else { (to, from) };
                if here != &current {
                    continue;
                }
                found.connections.insert(connection_id.clone());
                found.placements.insert(next.clone());
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    found
}

/// Which saved results an edit invalidated, and the order that brings them up to date.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaleImpact {
    /// Steps whose own recorded inputs changed, with the owner's reasons.
    pub direct: BTreeMap<StepId, Vec<String>>,
    /// Steps whose recorded inputs still match, but which read from a stale step.
    pub downstream: BTreeSet<StepId>,
    /// Every affected step, producers before consumers.
    pub rerun_order: Vec<StepId>,
}

impl StaleImpact {
    pub fn is_empty(&self) -> bool {
        self.rerun_order.is_empty()
    }

    pub fn affects(&self, step_id: &StepId) -> bool {
        self.direct.contains_key(step_id) || self.downstream.contains(step_id)
    }
}

impl WorkbenchOwner {
    /// Read which steps with a saved result on `canvas_id` are out of date, directly or through a
    /// stale producer. Never dispatches work.
    pub fn stale_impact(&self, canvas_id: &CanvasId) -> StaleImpact {
        let Some(canvas) = self.canvas(canvas_id) else {
            return StaleImpact::default();
        };
        let placed: Vec<StepId> = canvas
            .placements
            .iter()
            .filter_map(|placement| match &placement.target {
                PlacementTarget::Step { step_id } => Some(step_id.clone()),
                _ => None,
            })
            .collect();
        let reads: Vec<(&StepId, &StepId)> = canvas
            .connections
            .iter()
            .filter(|connection| connection.relationship == RelationshipKind::UsesResult)
            .filter_map(|connection| match (&connection.from, &connection.to) {
                (
                    ConnectionEndpoint::StepOutput { step_id: from, .. },
                    ConnectionTarget::StepInput { step_id: to, .. },
                ) => Some((from, to)),
                _ => None,
            })
            .collect();

        let mut impact = StaleImpact::default();
        for step_id in &placed {
            let Some(result) = self.latest_result_for_step(step_id) else {
                continue;
            };
            if let ResultFreshness::Stale { reasons } =
                self.result_freshness(&result.result_id, Some(canvas_id))
            {
                impact.direct.insert(step_id.clone(), reasons);
            }
        }

        let mut queue: VecDeque<StepId> = impact.direct.keys().cloned().collect();
        while let Some(current) = queue.pop_front() {
            for (from, to) in &reads {
                if **from == current
                    && self.latest_result_for_step(to).is_some()
                    && !impact.affects(to)
                {
                    impact.downstream.insert((*to).clone());
                    queue.push_back((*to).clone());
                }
            }
        }

        // `connect` refuses cycles, so repeatedly taking steps with no pending producer terminates.
        let mut pending: Vec<StepId> = placed
            .into_iter()
            .filter(|step_id| impact.affects(step_id))
            .collect();
        while !pending.is_empty() {
            let ready = pending
                .iter()
                .position(|step_id| {
                    !reads
                        .iter()
                        .any(|(from, to)| *to == step_id && pending.contains(from))
                })
                .unwrap_or(0);
            impact.rerun_order.push(pending.remove(ready));
        }
        impact
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ids::OperationKindId;
    use crate::model::CanvasPoint;
    use crate::registry::{
        DependencyAvailability, ExecutionPolicy, ExecutionRefusal, OperationDescriptor,
        OperationExecutor, OperationRegistry, PortSpec,
    };
    use crate::types::{TypedValue, ValueType};

    /// Two named inputs and two named outputs, so nothing can pass by treating a card as one port.
    struct Merge;

    impl OperationExecutor for Merge {
        fn descriptor(&self) -> OperationDescriptor {
            let port = |id: &str, required| PortSpec {
                port_id: PortId::new(id),
                label: id.to_string(),
                value_type: ValueType::TextDocument,
                required,
                relationship: RelationshipKind::UsesResult,
            };
            OperationDescriptor {
                kind_id: OperationKindId::new("test.merge"),
                title: "Merge".into(),
                search_aliases: Vec::new(),
                purpose: "Join two texts.".into(),
                action_label: "Merge".into(),
                inputs: vec![port("left", true), port("right", false)],
                outputs: vec![port("body", true), port("notes", true)],
                policy: ExecutionPolicy::DeterministicLocal {
                    target_label: "Local".into(),
                },
                required_dependencies: Vec::new(),
            }
        }

        fn execute(
            &self,
            inputs: &BTreeMap<PortId, TypedValue>,
        ) -> Result<TypedValue, ExecutionRefusal> {
            let body: Vec<String> = inputs.values().map(TypedValue::summary_text).collect();
            Ok(text(&body.join("+")))
        }

        fn execute_outputs(
            &self,
            inputs: &BTreeMap<PortId, TypedValue>,
        ) -> Result<BTreeMap<PortId, TypedValue>, ExecutionRefusal> {
            let body = self.execute(inputs)?;
            Ok(BTreeMap::from([
                (PortId::new("body"), body),
                (PortId::new("notes"), text("notes")),
            ]))
        }
    }

    fn text(body: &str) -> TypedValue {
        TypedValue::TextDocument {
            title: "Text".into(),
            body: body.into(),
        }
    }

    struct Fixture {
        owner: WorkbenchOwner,
        canvas_id: CanvasId,
        source: crate::ids::ObjectId,
        source_pl: PlacementId,
        first: (StepId, PlacementId),
        second: (StepId, PlacementId),
        sibling: (StepId, PlacementId),
    }

    impl Fixture {
        /// `source` feeds `first`, both outputs of `first` feed `second`, `other` feeds `sibling`.
        fn new() -> Self {
            let mut registry = OperationRegistry::new();
            registry.register(Arc::new(Merge));
            let mut owner = WorkbenchOwner::new_in_memory(registry, DependencyAvailability::new());
            let canvas_id = owner.create_canvas("Graph", None).unwrap().canvas_id;
            let at = CanvasPoint::new(0.0, 0.0);
            let mut object = |title: &str| {
                let (object, placement) = owner
                    .add_object_to_canvas(&canvas_id, title, text(title), at)
                    .unwrap();
                (object.object_id, placement)
            };
            let (source, source_pl) = object("source");
            let (other, _) = object("other");
            let mut step = || {
                let (step, placement) = owner
                    .add_step_to_canvas(&canvas_id, &OperationKindId::new("test.merge"), None, at)
                    .unwrap();
                (step.step_id, placement)
            };
            // Placed out of order, so a correct rerun order cannot come from placement order.
            let (second, first, sibling) = (step(), step(), step());
            let mut fixture = Self {
                owner,
                canvas_id,
                source: source.clone(),
                source_pl,
                first,
                second,
                sibling,
            };
            let (first, second, sibling) = (
                fixture.first.0.clone(),
                fixture.second.0.clone(),
                fixture.sibling.0.clone(),
            );
            fixture.read(
                ConnectionEndpoint::ObjectOutput { object_id: source },
                &first,
                "left",
            );
            fixture.read(output(&first, "body"), &second, "left");
            fixture.read(output(&first, "notes"), &second, "right");
            fixture.read(
                ConnectionEndpoint::ObjectOutput { object_id: other },
                &sibling,
                "left",
            );
            for step_id in [&first, &second, &sibling] {
                fixture.run(step_id);
            }
            fixture
        }

        fn read(&mut self, from: ConnectionEndpoint, step_id: &StepId, port: &str) {
            let to = ConnectionTarget::StepInput {
                step_id: step_id.clone(),
                port_id: PortId::new(port),
            };
            self.owner
                .connect(&self.canvas_id, RelationshipKind::UsesResult, from, to)
                .unwrap();
        }

        fn run(&mut self, step_id: &StepId) {
            self.owner
                .execute_step_now(&self.canvas_id, step_id)
                .unwrap();
        }

        fn canvas(&self) -> &CanvasRecord {
            self.owner.canvas(&self.canvas_id).unwrap()
        }

        fn place(&mut self, target: PlacementTarget) -> PlacementId {
            self.owner
                .place_external_reference(&self.canvas_id, target, CanvasPoint::new(0.0, 0.0))
                .unwrap()
        }
    }

    fn output(step_id: &StepId, port: &str) -> ConnectionEndpoint {
        ConnectionEndpoint::StepOutput {
            step_id: step_id.clone(),
            port_id: PortId::new(port),
        }
    }

    #[test]
    fn an_edit_marks_its_whole_route_stale_and_orders_the_rerun_without_running_anything() {
        let mut fixture = Fixture::new();
        assert!(fixture.owner.stale_impact(&fixture.canvas_id).is_empty());

        // A step that has never run has nothing to be stale.
        let (never_ran, _) = fixture
            .owner
            .add_step_to_canvas(
                &fixture.canvas_id,
                &OperationKindId::new("test.merge"),
                None,
                CanvasPoint::new(0.0, 0.0),
            )
            .unwrap();
        let second = fixture.second.0.clone();
        fixture.read(output(&second, "body"), &never_ran.step_id, "left");

        let dispatched = fixture.owner.dispatch_count();
        let source = fixture.source.clone();
        fixture
            .owner
            .update_object_value(&source, text("edited"))
            .unwrap();
        let first = fixture.first.0.clone();
        let impact = fixture.owner.stale_impact(&fixture.canvas_id);
        assert_eq!(impact.direct.keys().collect::<Vec<_>>(), [&first]);
        assert_eq!(impact.downstream.iter().collect::<Vec<_>>(), [&second]);
        assert_eq!(impact.rerun_order, [first.clone(), second.clone()]);
        assert!(!impact.affects(&fixture.sibling.0));
        assert!(!impact.affects(&never_ran.step_id));
        assert_eq!(fixture.owner.dispatch_count(), dispatched);

        // Rerunning only the producer leaves its reader stale in its own right.
        fixture.run(&first);
        let impact = fixture.owner.stale_impact(&fixture.canvas_id);
        assert_eq!(impact.direct.keys().collect::<Vec<_>>(), [&second]);
        assert!(impact.downstream.is_empty());
        assert_eq!(impact.rerun_order.iter().collect::<Vec<_>>(), [&second]);

        fixture.run(&second);
        assert!(fixture.owner.stale_impact(&fixture.canvas_id).is_empty());
    }

    #[test]
    fn endpoints_keep_the_port_they_name() {
        let fixture = Fixture::new();
        let index = EndpointIndex::new(fixture.canvas());
        let ends: Vec<(PortRef, PortRef)> = fixture
            .canvas()
            .connections
            .iter()
            .map(|c| {
                (
                    index.source(&c.from, &fixture.owner).unwrap(),
                    index.target(&c.to).unwrap(),
                )
            })
            .collect();
        let at = |placement: &PlacementId, key| PortRef::new(placement.clone(), key);
        assert_eq!(
            ends[..3],
            [
                (
                    at(&fixture.source_pl, PortKey::Value),
                    at(&fixture.first.1, PortKey::input("left"))
                ),
                (
                    at(&fixture.first.1, PortKey::output("body")),
                    at(&fixture.second.1, PortKey::input("left"))
                ),
                (
                    at(&fixture.first.1, PortKey::output("notes")),
                    at(&fixture.second.1, PortKey::input("right"))
                ),
            ]
        );
    }

    #[test]
    fn a_saved_result_without_a_card_leaves_from_the_step_that_made_it() {
        let mut fixture = Fixture::new();
        let result_id = fixture
            .owner
            .latest_result_for_step(&fixture.first.0)
            .unwrap()
            .result_id
            .clone();
        let endpoint = ConnectionEndpoint::ResultOutput {
            result_id: result_id.clone(),
        };
        let at_producer = EndpointIndex::new(fixture.canvas())
            .source(&endpoint, &fixture.owner)
            .unwrap();
        assert_eq!(
            at_producer,
            PortRef::new(fixture.first.1.clone(), PortKey::output("body"))
        );
        let card = fixture
            .owner
            .place_result_on_canvas(&fixture.canvas_id, &result_id, CanvasPoint::new(0.0, 0.0))
            .unwrap();
        assert_eq!(
            EndpointIndex::new(fixture.canvas()).source(&endpoint, &fixture.owner),
            Ok(PortRef::new(card, PortKey::Value))
        );
    }

    #[test]
    fn machines_runs_and_assignments_resolve_when_placed_and_say_why_when_not() {
        let mut fixture = Fixture::new();
        let machine = ConnectionEndpoint::MachineNode {
            resource_id: "builder".into(),
        };
        let run = ConnectionEndpoint::ActiveRunNode {
            run_id: "run-1".into(),
        };
        let assignment = |work_id: &str| ConnectionTarget::WorkAssignment {
            work_id: work_id.into(),
        };
        let index = EndpointIndex::new(fixture.canvas());
        for (gap, names) in [
            (index.source(&machine, &fixture.owner), "builder"),
            (index.source(&run, &fixture.owner), "run-1"),
            (index.target(&assignment("run-1")), "run-1"),
        ] {
            let reason = gap.expect_err("not placed yet").reason;
            assert!(reason.contains(names), "{reason}");
        }

        let machine_pl = fixture.place(PlacementTarget::Machine {
            resource_id: "builder".into(),
            label: "Builder".into(),
        });
        let run_pl = fixture.place(PlacementTarget::ActiveRun {
            run_id: "run-1".into(),
            thread_title: "Build".into(),
        });
        let mut index = EndpointIndex::new(fixture.canvas());
        assert_eq!(
            index.source(&machine, &fixture.owner),
            Ok(PortRef::new(machine_pl, PortKey::Provider))
        );
        assert_eq!(
            index.source(&run, &fixture.owner),
            Ok(PortRef::new(run_pl.clone(), PortKey::Provider))
        );
        assert_eq!(
            index.target(&assignment("run-1")),
            Ok(PortRef::new(run_pl, PortKey::Assignment))
        );

        // Work the host shows as a step rather than as a run card.
        assert!(index.target(&assignment("work-7")).is_err());
        index.link_work("work-7", fixture.first.1.clone());
        assert_eq!(
            index.target(&assignment("work-7")),
            Ok(PortRef::new(fixture.first.1.clone(), PortKey::Assignment))
        );
        index.link_work("work-8", PlacementId::new("elsewhere"));
        assert!(index.target(&assignment("work-8")).is_err());
    }

    #[test]
    fn lineage_follows_the_route_and_leaves_siblings_out() {
        let mut fixture = Fixture::new();
        // The sibling now shares the ancestor, which must not pull it into the route.
        let sibling = fixture.sibling.0.clone();
        let source = fixture.source.clone();
        fixture.read(
            ConnectionEndpoint::ObjectOutput { object_id: source },
            &sibling,
            "right",
        );
        let index = EndpointIndex::new(fixture.canvas());
        let route = lineage(
            fixture.canvas(),
            &fixture.owner,
            &index,
            &fixture.first.1,
            |_| true,
        );
        assert_eq!(
            route.placements,
            BTreeSet::from([
                fixture.source_pl.clone(),
                fixture.first.1.clone(),
                fixture.second.1.clone(),
            ])
        );
        assert_eq!(route.connections.len(), 3);
    }
}
