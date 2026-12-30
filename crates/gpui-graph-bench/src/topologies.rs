//! Deterministic benchmark topologies spanning normal to severe graph sizes.
//!
//! - [`TopologyKind::FanOut`]: 1 hub wired to 50 small nodes in a horizontal row to its right (51 nodes, 50 wires).
//! - [`TopologyKind::FourQueues`]: 4 hubs with rows of 50, 20, 5, and 1 small nodes plus 9 medium cards (89 nodes, 85 wires).
//! - [`TopologyKind::Dense`]: 12 clusters of 25 nodes each packed so wires detour around cards (300 nodes, 290 wires).
//! - [`TopologyKind::Thousand`]: 333 lanes of hub + alternating blocker + small node as in `benches/routing.rs` (999 nodes, 333 wires).

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use gpui_graph::{
    CanvasId, CanvasPoint, ConnectionEndpoint, ConnectionTarget, DependencyAvailability,
    GraphOwner, OperationRegistry, PlacementId, PlacementTarget, RelationshipKind,
};
use gpui_kit::SharedString;

use crate::host::{
    BenchHost, CardKind, CardSpec, ChurnEntry, HUB_HEIGHT, HUB_WIDTH, MEDIUM_WIDTH, SMALL_HEIGHT,
    SMALL_WIDTH,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopologyKind {
    FanOut,
    FourQueues,
    Dense,
    Thousand,
}

impl TopologyKind {
    pub const ALL: [Self; 4] = [Self::FanOut, Self::FourQueues, Self::Dense, Self::Thousand];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::FanOut => "fan_out",
            Self::FourQueues => "four_queues",
            Self::Dense => "dense",
            Self::Thousand => "thousand",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "fan_out" => Some(Self::FanOut),
            "four_queues" => Some(Self::FourQueues),
            "dense" => Some(Self::Dense),
            "thousand" => Some(Self::Thousand),
            _ => None,
        }
    }
}

impl fmt::Display for TopologyKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.slug())
    }
}

/// Deterministic drag target and invariant counts for a built topology.
#[derive(Debug, Clone)]
pub struct TopologyMeta {
    pub kind: TopologyKind,
    pub expected_placements: usize,
    pub expected_connections: usize,
    pub drag_target: PlacementId,
    pub drag_origin: CanvasPoint,
    /// Per-step delta along a back-and-forth sweep through a dense region.
    pub drag_step_delta: (f32, f32),
}

pub fn build_topology(kind: TopologyKind) -> (BenchHost, TopologyMeta) {
    match kind {
        TopologyKind::FanOut => build_fan_out(),
        TopologyKind::FourQueues => build_four_queues(),
        TopologyKind::Dense => build_dense(),
        TopologyKind::Thousand => build_thousand(),
    }
}

struct Builder {
    owner: GraphOwner,
    canvas_id: CanvasId,
    cards: BTreeMap<PlacementId, CardSpec>,
}

impl Builder {
    fn new(name: &str) -> Self {
        let mut owner =
            GraphOwner::new_in_memory(OperationRegistry::new(), DependencyAvailability::new());
        let canvas_id = owner
            .create_canvas(name, None)
            .expect("in-memory canvas")
            .canvas_id;
        Self {
            owner,
            canvas_id,
            cards: BTreeMap::new(),
        }
    }

    fn add_hub(
        &mut self,
        resource_id: String,
        title: String,
        runs: usize,
        pos: CanvasPoint,
    ) -> PlacementId {
        let pid = self
            .owner
            .place_external_reference(
                &self.canvas_id,
                PlacementTarget::Machine {
                    resource_id: resource_id.clone(),
                    label: title.clone(),
                },
                pos,
            )
            .expect("place hub");
        self.cards.insert(
            pid.clone(),
            CardSpec {
                kind: CardKind::Hub,
                id: SharedString::from(format!("bench-{resource_id}")),
                title: SharedString::from(title),
                meta: SharedString::from("arm64"),
                row_primary: SharedString::from("42% · 16 cores"),
                row_secondary: SharedString::from("38 GB free of 64 GB"),
                footer: SharedString::from(format!("184 GB disk · {runs} runs")),
                metric: SharedString::from("4s ago"),
                status: SharedString::from("Healthy"),
            },
        );
        pid
    }

    fn add_medium(
        &mut self,
        run_id: String,
        title: String,
        branch: &str,
        pos: CanvasPoint,
    ) -> PlacementId {
        let pid = self
            .owner
            .place_external_reference(
                &self.canvas_id,
                PlacementTarget::ActiveRun {
                    run_id: run_id.clone(),
                    thread_title: title.clone(),
                },
                pos,
            )
            .expect("place medium card");
        self.cards.insert(
            pid.clone(),
            CardSpec {
                kind: CardKind::Medium,
                id: SharedString::from(format!("bench-{run_id}")),
                title: SharedString::from(title),
                meta: SharedString::from("agent"),
                row_primary: SharedString::from(branch.to_string()),
                row_secondary: SharedString::from("active"),
                footer: SharedString::from("2s ago"),
                metric: SharedString::from("3.4 GB"),
                status: SharedString::from("Running"),
            },
        );
        pid
    }

    fn add_small(&mut self, run_id: String, title: String, pos: CanvasPoint) -> PlacementId {
        let pid = self
            .owner
            .place_external_reference(
                &self.canvas_id,
                PlacementTarget::ActiveRun {
                    run_id: run_id.clone(),
                    thread_title: title.clone(),
                },
                pos,
            )
            .expect("place small card");
        self.cards.insert(
            pid.clone(),
            CardSpec {
                kind: CardKind::Small,
                id: SharedString::from(format!("bench-{run_id}")),
                title: SharedString::from(title),
                meta: SharedString::from("task"),
                row_primary: SharedString::from("queued"),
                row_secondary: SharedString::from("running"),
                footer: SharedString::from("1s ago"),
                metric: SharedString::from("1.1G"),
                status: SharedString::from("Running"),
            },
        );
        pid
    }

    fn wire_hub_to_run(&mut self, hub_id: &str, run_id: &str) -> gpui_graph::ConnectionId {
        self.owner
            .connect(
                &self.canvas_id,
                RelationshipKind::AssignedTo,
                ConnectionEndpoint::MachineNode {
                    resource_id: hub_id.to_string(),
                },
                ConnectionTarget::WorkAssignment {
                    work_id: run_id.to_string(),
                },
            )
            .expect("wire hub to run")
            .connection_id
    }
}

/// a. `fan_out`: one hub wired to 50 small nodes in a horizontal row to its right.
fn build_fan_out() -> (BenchHost, TopologyMeta) {
    let mut b = Builder::new("bench-fan-out");
    let hub_id = "fan-hub-0".to_string();
    b.add_hub(
        hub_id.clone(),
        "Build hub 0".into(),
        50,
        CanvasPoint::new(48.0, 120.0),
    );

    let row_x = 48.0 + HUB_WIDTH + 60.0;
    let row_y = 120.0 + (HUB_HEIGHT - SMALL_HEIGHT) * 0.5;
    let pitch_x = SMALL_WIDTH + 16.0;

    let mut churn_queue = VecDeque::with_capacity(50);
    let mut drag_target = None;
    let mut drag_origin = CanvasPoint::new(row_x, row_y);

    for i in 0..50 {
        let run_id = format!("fan-small-{i}");
        let pos = CanvasPoint::new(row_x + i as f32 * pitch_x, row_y);
        let pid = b.add_small(run_id.clone(), format!("Worker {i:02}"), pos);
        let cid = b.wire_hub_to_run(&hub_id, &run_id);
        if i == 3 {
            drag_target = Some(pid.clone());
            drag_origin = pos;
        }
        churn_queue.push_back(ChurnEntry {
            placement_id: pid,
            connection_id: cid,
            position: pos,
        });
    }

    let host = BenchHost::new(b.owner, b.canvas_id, b.cards, hub_id, churn_queue);
    let meta = TopologyMeta {
        kind: TopologyKind::FanOut,
        expected_placements: 51,
        expected_connections: 50,
        drag_target: drag_target.expect("fan_out drag target"),
        drag_origin,
        drag_step_delta: (18.0, 8.0),
    };
    (host, meta)
}

/// b. `four_queues`: four hubs with rows of 50, 20, 5, and 1 small nodes, plus 9 medium cards.
fn build_four_queues() -> (BenchHost, TopologyMeta) {
    let mut b = Builder::new("bench-four-queues");
    let queue_lengths = [50usize, 20, 5, 1];
    let row_x = 48.0 + HUB_WIDTH + 60.0;
    let small_pitch_x = SMALL_WIDTH + 16.0;
    let hub_pitch_y = 180.0;

    let mut churn_queue = VecDeque::with_capacity(50);
    let mut drag_target = None;
    let mut drag_origin = CanvasPoint::new(row_x, 90.0);

    for (h, &count) in queue_lengths.iter().enumerate() {
        let hub_id = format!("fq-hub-{h}");
        let hub_y = 48.0 + h as f32 * hub_pitch_y;
        b.add_hub(
            hub_id.clone(),
            format!("Queue hub {h}"),
            count,
            CanvasPoint::new(48.0, hub_y),
        );
        let small_y = hub_y + (HUB_HEIGHT - SMALL_HEIGHT) * 0.5;
        for i in 0..count {
            let run_id = format!("fq-h{h}-s{i}");
            let pos = CanvasPoint::new(row_x + i as f32 * small_pitch_x, small_y);
            let pid = b.add_small(run_id.clone(), format!("Q{h}-{i:02}"), pos);
            let cid = b.wire_hub_to_run(&hub_id, &run_id);
            if h == 0 {
                if i == 3 {
                    drag_target = Some(pid.clone());
                    drag_origin = pos;
                }
                churn_queue.push_back(ChurnEntry {
                    placement_id: pid,
                    connection_id: cid,
                    position: pos,
                });
            }
        }
    }

    // 9 medium cards arranged in a 3x3 band below the four hub rows, wired round-robin to the hubs.
    let medium_base_y = 48.0 + queue_lengths.len() as f32 * hub_pitch_y;
    let medium_pitch_x = MEDIUM_WIDTH + 24.0;
    let medium_pitch_y = 58.0;
    for m in 0..9 {
        let col = m % 3;
        let row = m / 3;
        let run_id = format!("fq-med-{m}");
        let pos = CanvasPoint::new(
            row_x + col as f32 * medium_pitch_x,
            medium_base_y + row as f32 * medium_pitch_y,
        );
        b.add_medium(
            run_id.clone(),
            format!("Agent run {m}"),
            "main · cargo test",
            pos,
        );
        let hub_id = format!("fq-hub-{}", m % queue_lengths.len());
        b.wire_hub_to_run(&hub_id, &run_id);
    }

    let host = BenchHost::new(
        b.owner,
        b.canvas_id,
        b.cards,
        "fq-hub-0".to_string(),
        churn_queue,
    );
    let meta = TopologyMeta {
        kind: TopologyKind::FourQueues,
        expected_placements: 4 + 76 + 9,
        expected_connections: 76 + 9,
        drag_target: drag_target.expect("four_queues drag target"),
        drag_origin,
        drag_step_delta: (16.0, 14.0),
    };
    (host, meta)
}

/// c. `dense`: 12 clusters of 25 nodes each (300 nodes, 290 wires), packed so wires detour around cards.
///
/// Each cluster contains:
/// - 1 hub (left)
/// - 4 medium cards in a blocking vertical column immediately to the hub's right
/// - 20 small cards in a 4x5 tight grid directly behind the medium column
///
/// Every hub wires to its 4 medium and 20 small cards (12 * 24 = 288 wires), plus 2 inter-cluster
/// links between adjacent clusters (290 wires total). Because the medium column and front small
/// columns sit directly across the horizontal path from the hub, wires must detour around cards.
fn build_dense() -> (BenchHost, TopologyMeta) {
    let mut b = Builder::new("bench-dense");

    let cluster_cols = 4usize;
    let cluster_pitch_x = 1260.0;
    let cluster_pitch_y = 276.0;

    let mut churn_queue = VecDeque::with_capacity(20);
    let mut drag_target = None;
    let mut drag_origin = CanvasPoint::new(48.0, 48.0);

    for c in 0..12 {
        let cx = 48.0 + (c % cluster_cols) as f32 * cluster_pitch_x;
        let cy = 48.0 + (c / cluster_cols) as f32 * cluster_pitch_y;

        let hub_id = format!("dense-hub-{c}");
        b.add_hub(
            hub_id.clone(),
            format!("Cluster {c:02} hub"),
            24,
            CanvasPoint::new(cx, cy + 56.0),
        );

        // Blocking column of 4 medium cards right in front of the hub's provider port.
        let med_x = cx + HUB_WIDTH + 28.0;
        for m in 0..4 {
            let run_id = format!("dense-c{c}-m{m}");
            let pos = CanvasPoint::new(med_x, cy + m as f32 * 56.0);
            let pid = b.add_medium(
                run_id.clone(),
                format!("C{c:02} worker {m}"),
                "dense/pipeline",
                pos,
            );
            b.wire_hub_to_run(&hub_id, &run_id);
            if c == 0 && m == 1 {
                drag_target = Some(pid);
                drag_origin = pos;
            }
        }

        // Tight 4x5 grid of 20 small cards behind the medium column.
        let small_base_x = med_x + MEDIUM_WIDTH + 28.0;
        for s in 0..20 {
            let sc = s % 4;
            let sr = s / 4;
            let run_id = format!("dense-c{c}-s{s}");
            let pos = CanvasPoint::new(
                small_base_x + sc as f32 * (SMALL_WIDTH + 18.0),
                cy + sr as f32 * (SMALL_HEIGHT + 16.0),
            );
            let pid = b.add_small(run_id.clone(), format!("C{c:02}-{s:02}"), pos);
            let cid = b.wire_hub_to_run(&hub_id, &run_id);
            if c == 0 {
                churn_queue.push_back(ChurnEntry {
                    placement_id: pid,
                    connection_id: cid,
                    position: pos,
                });
            }
        }
    }

    // Two inter-cluster wires across clusters 0->1 and 1->2 (total 288 + 2 = 290 wires).
    // Cluster 0's small nodes are churned, so target cluster 1 and cluster 2 small nodes instead.
    b.wire_hub_to_run("dense-hub-0", "dense-c1-s0");
    b.wire_hub_to_run("dense-hub-1", "dense-c2-s0");

    let host = BenchHost::new(
        b.owner,
        b.canvas_id,
        b.cards,
        "dense-hub-0".to_string(),
        churn_queue,
    );
    let meta = TopologyMeta {
        kind: TopologyKind::Dense,
        expected_placements: 300,
        expected_connections: 290,
        drag_target: drag_target.expect("dense drag target"),
        drag_origin,
        drag_step_delta: (22.0, 14.0),
    };
    (host, meta)
}

/// d. `thousand`: 999 cards and 333 wires in alternating blocked/clear lanes, mirroring `benches/routing.rs`.
fn build_thousand() -> (BenchHost, TopologyMeta) {
    let mut b = Builder::new("bench-thousand");
    let lanes = 333usize;
    let lane_pitch_y = 200.0;
    let blocker_x = 48.0 + HUB_WIDTH + 48.0;
    let small_x = blocker_x + MEDIUM_WIDTH + 48.0;

    let mut churn_queue = VecDeque::with_capacity(1);
    let mut drag_target = None;
    let mut drag_origin = CanvasPoint::new(small_x, 90.0);

    for i in 0..lanes {
        let y = 48.0 + i as f32 * lane_pitch_y;
        let hub_id = format!("k-hub-{i}");
        b.add_hub(
            hub_id.clone(),
            format!("Lane {i:03} hub"),
            1,
            CanvasPoint::new(48.0, y),
        );

        // Intervening card alternates between blocking the wire (y + 36) and sitting clear below it (y + 130).
        let blocker_y = if i % 2 == 0 { y + 36.0 } else { y + 130.0 };
        b.add_medium(
            format!("k-mid-{i}"),
            format!("Obstacle {i:03}"),
            "lane-guard",
            CanvasPoint::new(blocker_x, blocker_y),
        );

        let small_id = format!("k-small-{i}");
        let small_pos = CanvasPoint::new(small_x, y + (HUB_HEIGHT - SMALL_HEIGHT) * 0.5);
        let small_pid = b.add_small(small_id.clone(), format!("Run {i:03}"), small_pos);
        let cid = b.wire_hub_to_run(&hub_id, &small_id);
        if i == 0 {
            drag_target = Some(small_pid.clone());
            drag_origin = small_pos;
            churn_queue.push_back(ChurnEntry {
                placement_id: small_pid,
                connection_id: cid,
                position: small_pos,
            });
        }
    }

    let host = BenchHost::new(
        b.owner,
        b.canvas_id,
        b.cards,
        "k-hub-0".to_string(),
        churn_queue,
    );
    let meta = TopologyMeta {
        kind: TopologyKind::Thousand,
        expected_placements: 999,
        expected_connections: 333,
        drag_target: drag_target.expect("thousand drag target"),
        drag_origin,
        drag_step_delta: (-14.0, 20.0),
    };
    (host, meta)
}

#[cfg(test)]
mod tests {
    use gpui_graph::EndpointIndex;

    use super::*;

    #[test]
    fn topologies_match_expected_counts_and_resolve_all_endpoints() {
        let expected = [
            (TopologyKind::FanOut, 51, 50),
            (TopologyKind::FourQueues, 89, 85),
            (TopologyKind::Dense, 300, 290),
            (TopologyKind::Thousand, 999, 333),
        ];
        for (kind, placements, connections) in expected {
            let (host, meta) = build_topology(kind);
            assert_eq!(meta.expected_placements, placements, "{kind}");
            assert_eq!(meta.expected_connections, connections, "{kind}");
            assert_eq!(host.placement_count(), placements, "{kind}");
            assert_eq!(host.connection_count(), connections, "{kind}");

            let canvas = host.owner.canvas(host.canvas_id()).expect("canvas");
            let index = EndpointIndex::new(canvas);
            for conn in &canvas.connections {
                assert!(
                    index.source(&conn.from, &host.owner).is_ok(),
                    "{kind}: unresolved source for {:?}",
                    conn.connection_id
                );
                assert!(
                    index.target(&conn.to).is_ok(),
                    "{kind}: unresolved target for {:?}",
                    conn.connection_id
                );
            }
        }
    }

    #[test]
    fn churn_preserves_exact_counts_and_endpoint_resolution() {
        for kind in TopologyKind::ALL {
            let (mut host, meta) = build_topology(kind);
            for _ in 0..64 {
                host.churn_one_model();
            }
            assert_eq!(host.churn_steps(), 64, "{kind}");
            assert_eq!(host.placement_count(), meta.expected_placements, "{kind}");
            assert_eq!(host.connection_count(), meta.expected_connections, "{kind}");

            let canvas = host.owner.canvas(host.canvas_id()).expect("canvas");
            let index = EndpointIndex::new(canvas);
            for conn in &canvas.connections {
                assert!(index.source(&conn.from, &host.owner).is_ok(), "{kind}");
                assert!(index.target(&conn.to).is_ok(), "{kind}");
            }
        }
    }
}
