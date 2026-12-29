//! Sample-only projection of the same machines, assignments and run identities.
//! The groups below are explicit fixture records. Never join on a branch string.
use crate::fixture::INDEX_RUN;
use crate::telemetry::Fleet;
use gpui_graph::{
    CanvasMode, CanvasPlacement, CanvasPoint, CanvasRecord, ConnectionEndpoint, ConnectionId,
    ConnectionTarget, GraphConnection, GraphOwner, MeasuredNodeSize, PlacementId, PlacementTarget,
    RelationshipKind, TypedValue,
};
use gpui_graph_canvas::CanvasCaption;
use std::collections::BTreeMap;

/// One recorded checkout per run. The short commits are invented examples.
/// Two checkouts can be grouped even when one revision is unknown.
pub struct Checkout {
    pub run: &'static str,
    pub summary: &'static str,
    pub commit: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub struct Branch {
    pub name: &'static str,
    /// In no particular order. No checkout speaks for the others.
    pub checkouts: &'static [Checkout],
}

impl Branch {
    pub fn checkout(&self, run: &str) -> Option<&'static Checkout> {
        self.checkouts.iter().find(|checkout| checkout.run == run)
    }

    /// What is known about the revision, taking every checkout into account.
    pub fn revision(&self) -> String {
        let known: Vec<_> = self.checkouts.iter().filter_map(|c| c.commit).collect();
        let unverified = self.checkouts.len() - known.len();
        match known.split_first() {
            None => "Commit unverified".into(),
            Some((first, rest)) if rest.iter().any(|other| other != first) => {
                "Checkouts at different commits".into()
            }
            Some((commit, _)) if unverified == 0 => format!("Commit {commit}"),
            Some((commit, _)) => format!("{commit} · {unverified} unverified"),
        }
    }
}

pub const BENCHMARKS: &str = "benchmarks";
pub const BRANCHES: &[Branch] = &[
    Branch {
        name: "site/copy-pass",
        checkouts: &[Checkout {
            run: "onboarding-copy",
            summary: "Two versions ready. Which one?",
            commit: None,
        }],
    },
    Branch {
        name: "search/filters",
        checkouts: &[Checkout {
            run: "filter-review",
            summary: "Reviewing date filter tests",
            commit: Some("b8a49e1"),
        }],
    },
    Branch {
        name: "handbook/notes-4.2",
        checkouts: &[Checkout {
            run: "release-notes",
            summary: "Grouping 23 changes",
            commit: Some("312a4de"),
        }],
    },
    Branch {
        name: "search/strict-types",
        checkouts: &[Checkout {
            run: "type-check",
            summary: "41 of 58 errors fixed",
            commit: Some("c512840"),
        }],
    },
    Branch {
        name: "gateway/flaky-tests",
        checkouts: &[Checkout {
            run: "api-tests",
            summary: "Retesting a shared port",
            commit: None,
        }],
    },
    Branch {
        name: "search/index-v2",
        checkouts: &[
            Checkout {
                run: INDEX_RUN,
                summary: "17 of 24 shards built · both indexes loaded",
                commit: Some("3f82b7a"),
            },
            Checkout {
                run: BENCHMARKS,
                summary: "First pass done · second pass unconfirmed",
                commit: None,
            },
        ],
    },
    Branch {
        name: "gateway/main",
        checkouts: &[Checkout {
            run: "dependency-scan",
            summary: "312 checked · two updates needed",
            commit: Some("cc3f428"),
        }],
    },
    Branch {
        name: "handbook/main",
        checkouts: &[Checkout {
            run: "link-check",
            summary: "Six dead links found",
            commit: Some("923ca12"),
        }],
    },
];

const MACHINES: f32 = 48.;
const RUNS: f32 = MACHINES + 174. + 56.;
const BRANCH: f32 = RUNS + 336. + 56.;
const HEIGHT: f32 = 46.;
const GAP: f32 = 16.;

pub struct History {
    pub canvas: CanvasRecord,
    pub groups: BTreeMap<PlacementId, Branch>,
}

impl History {
    pub fn project(
        mut canvas: CanvasRecord,
        fleet: &Fleet,
        branches: &[Branch],
        owner: &mut GraphOwner,
    ) -> Self {
        canvas.context_mode = CanvasMode::History;
        canvas.placements.retain(|p| !matches!(&p.target, PlacementTarget::ActiveRun{run_id,..} if fleet.run(run_id).is_none()));
        let mut groups = BTreeMap::new();
        let mut rows = BTreeMap::new();
        let mut top = 48.;
        for branch in branches {
            let id = PlacementId::new(format!("branch-{}", branch.name));
            let y = top + (branch.checkouts.len() - 1) as f32 * (HEIGHT + GAP) / 2.;
            let object = owner
                .create_object(
                    branch.name,
                    TypedValue::TextDocument {
                        title: branch.name.into(),
                        body: "Sample checkout group".into(),
                    },
                )
                .expect("in-memory sample branch");
            canvas.placements.push(CanvasPlacement {
                placement_id: id.clone(),
                target: PlacementTarget::Object {
                    object_id: object.object_id,
                },
                position: CanvasPoint::new(BRANCH, y),
            });
            // A recorded checkout can outlive its run. There is nothing to draw it from then.
            let present = |entry: &&Checkout| fleet.run(entry.run).is_some();
            for entry in branch.checkouts.iter().filter(present) {
                rows.insert(entry.run, top);
                top += HEIGHT + GAP;
                canvas.connections.push(GraphConnection {
                    connection_id: ConnectionId::new(format!("checkout-{}", entry.run)),
                    relationship: RelationshipKind::Contains,
                    from: ConnectionEndpoint::ActiveRunNode {
                        run_id: entry.run.into(),
                    },
                    to: ConnectionTarget::Container {
                        placement_id: id.clone(),
                    },
                });
            }
            groups.insert(id, *branch);
        }
        // Runs nobody recorded a checkout for still belong to the picture.
        for run in &fleet.runs {
            rows.entry(run.id.as_str()).or_insert_with(|| {
                let row = top;
                top += HEIGHT + GAP;
                row
            });
        }
        for node in &mut canvas.placements {
            match &node.target {
                PlacementTarget::Machine { resource_id, .. } => {
                    let mut ys = fleet.runs_on(resource_id).map(|r| rows[r.id.as_str()]);
                    let first = ys.next().unwrap_or(48.);
                    let (lo, hi) = ys.fold((first, first), |(lo, hi), y| (lo.min(y), hi.max(y)));
                    node.position = CanvasPoint::new(MACHINES, (lo + hi) / 2.);
                }
                PlacementTarget::ActiveRun { run_id, .. } => {
                    node.position = CanvasPoint::new(RUNS, rows[run_id.as_str()])
                }
                _ => {}
            }
        }
        Self { canvas, groups }
    }

    pub fn captions() -> Vec<CanvasCaption> {
        [
            (MACHINES, "Machines"),
            (RUNS, "Runs · last conversation update"),
            (BRANCH, "Branch · sample checkout"),
        ]
        .map(|(x, text)| CanvasCaption {
            text: text.into(),
            position: CanvasPoint::new(x, 24.),
        })
        .into()
    }

    pub fn size(target: &PlacementTarget) -> MeasuredNodeSize {
        let width = match target {
            PlacementTarget::Machine { .. } => 174.,
            PlacementTarget::ActiveRun { .. } => 336.,
            _ => 222.,
        };
        MeasuredNodeSize {
            width,
            height: HEIGHT,
        }
    }
}
