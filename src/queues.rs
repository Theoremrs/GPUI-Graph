//! The build queues that are open, drawn over the fleet's canvas.
//!
//! The canvas itself never learns about builds. Closing a queue therefore leaves the arrangement
//! exactly as it was, and nothing about builds that have gone is kept.

use std::collections::BTreeMap;

use gpui_graph::{
    CanvasPlacement, CanvasPoint, CanvasRecord, CanvasRect, ConnectionEndpoint, ConnectionId,
    ConnectionTarget, GraphConnection, PlacementId, PlacementTarget, RelationshipKind,
};

use crate::builds::{Build, BuildQueue};
use crate::shelf::{BUILD_HEIGHT, BUILD_WIDTH, Row};

/// Starts the placement ID of every build, which is also its run ID on the canvas.
pub const BUILD_PREFIX: &str = "build/";
/// How long a build takes to move up.
const MOVE_S: f32 = 0.24;

struct Card {
    build: Build,
    placement: PlacementId,
    /// Where it was drawn when it last had to move, relative to its place.
    drift: CanvasPoint,
    arriving: bool,
}

struct OpenQueue {
    machine: String,
    row: Row,
    cards: Vec<Card>,
    /// From 0, where every build was, to 1, where it belongs.
    progress: f32,
}

impl OpenQueue {
    fn left_to_move(&self) -> f32 {
        let t = self.progress.clamp(0.0, 1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    }

    fn offset(&self, card: &Card) -> CanvasPoint {
        let left = self.left_to_move();
        CanvasPoint::new(card.drift.x * left, card.drift.y * left)
    }
}

#[derive(Default)]
pub struct Queues {
    /// In the order they were opened.
    open: Vec<OpenQueue>,
    index: BTreeMap<PlacementId, (usize, usize)>,
}

impl Queues {
    pub fn is_open(&self, machine: &str) -> bool {
        self.open.iter().any(|queue| queue.machine == machine)
    }

    /// The open machines, the one opened last at the end.
    pub fn machines(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.open.iter().map(|queue| queue.machine.as_str())
    }

    pub fn close(&mut self, machine: &str) {
        self.open.retain(|queue| queue.machine != machine);
        self.reindex();
    }

    fn find(&self, placement: &PlacementId) -> Option<(&OpenQueue, &Card)> {
        let (queue, card) = *self.index.get(placement)?;
        let queue = &self.open[queue];
        Some((queue, &queue.cards[card]))
    }

    /// The build a card stands for, and its machine.
    pub fn build(&self, placement: &PlacementId) -> Option<(&str, &Build)> {
        self.find(placement)
            .map(|(queue, card)| (queue.machine.as_str(), &card.build))
    }

    /// Where a build is drawn relative to its place while the queue moves up.
    pub fn offset(&self, placement: &PlacementId) -> CanvasPoint {
        self.find(placement)
            .map_or(CanvasPoint::new(0.0, 0.0), |(queue, card)| {
                queue.offset(card)
            })
    }

    pub fn opacity(&self, placement: &PlacementId) -> f32 {
        self.find(placement)
            .filter(|(_, card)| card.arriving)
            .map_or(1.0, |(queue, _)| 1.0 - queue.left_to_move())
    }

    /// The corners of the wire between a build and its machine.
    pub fn corners(&self, placement: &PlacementId) -> Option<[CanvasPoint; 2]> {
        let (_, ix) = *self.index.get(placement)?;
        let (queue, card) = self.find(placement)?;
        let x = queue.row.place(ix).x + queue.offset(card).x;
        Some(queue.row.corners(x))
    }

    /// The places of the first `most` builds of every open queue.
    pub fn heads(&self, most: usize) -> impl Iterator<Item = CanvasRect> {
        self.open.iter().flat_map(move |queue| {
            (0..queue.cards.len().min(most)).map(|ix| {
                let at = queue.row.place(ix);
                CanvasRect::new(at.x, at.y, BUILD_WIDTH, BUILD_HEIGHT)
            })
        })
    }

    pub fn is_moving(&self) -> bool {
        self.open.iter().any(|queue| queue.progress < 1.0)
    }

    pub fn advance(&mut self, seconds: f32) {
        for queue in &mut self.open {
            queue.progress = (queue.progress + seconds / MOVE_S).min(1.0);
        }
    }

    /// Space the open queues use, given where their machines are.
    pub fn footprints(&self, machine: impl Fn(&str) -> Option<CanvasRect>) -> Vec<CanvasRect> {
        self.open
            .iter()
            .filter_map(|queue| {
                Some(
                    queue
                        .row
                        .footprint(&machine(&queue.machine)?, queue.cards.len()),
                )
            })
            .flatten()
            .collect()
    }

    /// Open `machine`'s queue as well. [`Self::arrange`] fills it.
    pub fn open(&mut self, machine: &str) {
        if !self.is_open(machine) {
            self.open.push(OpenQueue {
                machine: machine.into(),
                row: Row::default(),
                cards: Vec::new(),
                progress: 1.0,
            });
        }
    }

    /// Bring every open queue up to date. A row stays where it is for as long as it fits there.
    ///
    /// `card` gives the machine's own card and where its row should start; `taken` every card a
    /// row has to stay clear of, other than that machine's.
    pub fn arrange(
        &mut self,
        known: &BTreeMap<String, BuildQueue>,
        card: impl Fn(&str) -> Option<(CanvasRect, f32)>,
        taken: impl Fn(&str) -> Vec<CanvasRect>,
    ) {
        self.open.retain(|queue| card(&queue.machine).is_some());
        for ix in 0..self.open.len() {
            let machine = self.open[ix].machine.clone();
            let Some((place, aligned)) = card(&machine) else {
                continue;
            };
            let builds = known.get(&machine).map_or(&[][..], BuildQueue::builds);
            let mut obstacles = taken(&machine);
            for (other, queue) in self.open.iter().enumerate() {
                if other != ix
                    && let Some((place, _)) = card(&queue.machine)
                {
                    obstacles.extend(queue.row.footprint(&place, queue.cards.len()));
                }
            }
            let queue = &mut self.open[ix];
            let row = if queue.row.fits(&place, builds.len(), &obstacles) {
                queue.row
            } else {
                Row::find(&place, builds.len(), aligned, &obstacles)
            };
            queue.settle(row, builds);
        }
        self.reindex();
    }

    fn reindex(&mut self) {
        self.index = self
            .open
            .iter()
            .enumerate()
            .flat_map(|(queue, open)| {
                open.cards
                    .iter()
                    .enumerate()
                    .map(move |(card, c)| (c.placement.clone(), (queue, card)))
            })
            .collect();
    }

    /// `base` with the open queues on it, or `None` when none is open.
    pub fn draw(&self, base: &CanvasRecord) -> Option<CanvasRecord> {
        if self.open.is_empty() {
            return None;
        }
        let mut canvas = base.clone();
        for queue in &self.open {
            for (ix, card) in queue.cards.iter().enumerate() {
                canvas.placements.push(CanvasPlacement {
                    placement_id: card.placement.clone(),
                    target: PlacementTarget::ActiveRun {
                        run_id: card.placement.as_str().into(),
                        thread_title: card.build.name.clone(),
                    },
                    position: queue.row.place(ix),
                });
                canvas.connections.push(GraphConnection {
                    connection_id: ConnectionId::new(format!("queued/{}", card.placement.as_str())),
                    relationship: RelationshipKind::Contains,
                    from: ConnectionEndpoint::MachineNode {
                        resource_id: queue.machine.clone(),
                    },
                    to: ConnectionTarget::Container {
                        placement_id: card.placement.clone(),
                    },
                });
            }
        }
        Some(canvas)
    }
}

impl OpenQueue {
    fn settle(&mut self, row: Row, builds: &[Build]) {
        // Where each build is drawn right now, so that a change half way through a move goes on
        // from there.
        let was: BTreeMap<&str, (CanvasPoint, bool)> = self
            .cards
            .iter()
            .enumerate()
            .map(|(ix, card)| {
                let (place, offset) = (self.row.place(ix), self.offset(card));
                let at = CanvasPoint::new(place.x + offset.x, place.y + offset.y);
                (card.build.id.as_str(), (at, card.arriving))
            })
            .collect();
        let arriving_still = self.progress < 1.0;
        let cards: Vec<Card> = builds
            .iter()
            .enumerate()
            .map(|(ix, build)| {
                let place = row.place(ix);
                let before = was.get(build.id.as_str());
                Card {
                    placement: PlacementId::new(format!(
                        "{BUILD_PREFIX}{}/{}",
                        self.machine, build.id
                    )),
                    build: build.clone(),
                    drift: before.map_or(CanvasPoint::new(0.0, 0.0), |(at, _)| {
                        CanvasPoint::new(at.x - place.x, at.y - place.y)
                    }),
                    arriving: before.is_none_or(|(_, arriving)| *arriving && arriving_still),
                }
            })
            .collect();
        let changed = cards
            .iter()
            .any(|card| card.arriving || card.drift.x != 0.0 || card.drift.y != 0.0);
        self.progress = if changed { 0.0 } else { 1.0 };
        self.cards = cards;
        self.row = row;
    }
}
