//! Finds room for cards among cards that are already there.
//!
//! Nothing here moves a card someone else placed: whatever arrives later makes do with what is
//! free. Pure geometry in canvas units.

use gpui_graph::{CanvasPoint, CanvasRect};

/// The least the graph leaves between two cards.
pub const GAP: f32 = 14.0;
/// Nothing is put higher than this by itself, unless it belongs to a card that already is.
const EDGE: f32 = 16.0;

pub const BUILD_WIDTH: f32 = 148.0;
pub const BUILD_HEIGHT: f32 = 30.0;
/// From one build to the next, with room for a branch between them.
pub const BUILD_PITCH: f32 = BUILD_WIDTH + 22.0;
/// Where a branch leaves the rail, ahead of its build.
const BRANCH: f32 = 11.0;
const RAIL_DROP: f32 = 12.0;
/// Free space on either side of a rail. Two of these fit in the least gap between two cards.
const RAIL_ROOM: f32 = 6.0;
/// Space that leaves no doubt which cards a rail belongs to, worth a small detour.
const ROOMY: f32 = 12.0;
const DETOUR: f32 = 64.0;
/// From a machine to where its rail turns.
const TURN: f32 = 14.0;
/// From the last card a rail passes to the first build.
pub const LEAD: f32 = 44.0;

fn touches(a: &CanvasRect, b: &CanvasRect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

fn is_free(space: &CanvasRect, taken: &[CanvasRect]) -> bool {
    !taken.iter().any(|card| touches(space, card))
}

fn grown(rect: &CanvasRect, by: f32) -> CanvasRect {
    CanvasRect::new(
        rect.x - by,
        rect.y - by,
        rect.width + by * 2.0,
        rect.height + by * 2.0,
    )
}

/// The free place nearest to `wanted`: straight up or down, or in one of the columns to the right,
/// each `column` further, when its own column is full nearby.
pub fn nearest_room(wanted: CanvasRect, taken: &[CanvasRect], column: f32) -> CanvasPoint {
    /// A column aside is easier to follow back to its machine than the same way up or down.
    const ASIDE: f32 = 0.4;
    /// Less than the gap, so that a card exactly one gap away counts as free.
    const HAIR: f32 = 0.1;
    let top = EDGE.min(wanted.y);
    let mut best: Option<(f32, CanvasPoint)> = None;
    for ix in 0.. {
        let aside = ix as f32 * column * ASIDE;
        if best.is_some_and(|(cost, _)| cost <= aside) {
            break;
        }
        let x = wanted.x + ix as f32 * column;
        // Heights between which the space would come too close to a card in this column.
        let mut blocked: Vec<(f32, f32)> = taken
            .iter()
            .filter(|card| card.x < x + wanted.width + GAP - HAIR && x - GAP + HAIR < card.right())
            .map(|card| (card.y - GAP - wanted.height, card.bottom() + GAP))
            .collect();
        blocked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut joined: Vec<(f32, f32)> = Vec::new();
        for (from, to) in blocked {
            match joined.last_mut() {
                Some(last) if from + HAIR < last.1 => last.1 = last.1.max(to),
                _ => joined.push((from, to)),
            }
        }
        let around = joined
            .into_iter()
            .find(|(from, to)| from + HAIR < wanted.y && wanted.y < to - HAIR);
        let (above, below) = around.unwrap_or((wanted.y, wanted.y));
        let y = if above >= top && wanted.y - above <= below - wanted.y {
            above
        } else {
            below
        };
        let cost = aside + (y - wanted.y).abs();
        if best.is_none_or(|(least, _)| cost < least) {
            best = Some((cost, CanvasPoint::new(x, y)));
        }
    }
    best.expect("some column is empty").1
}

/// Where a card dropped at `dropped` stays: right there, unless it would cover another one. Then
/// it moves aside, up or down by as little as it takes.
pub fn beside_others(dropped: CanvasRect, taken: &[CanvasRect]) -> CanvasPoint {
    let here = CanvasPoint::new(dropped.x, dropped.y);
    if is_free(&dropped, taken) {
        return here;
    }
    let (width, height) = (dropped.width, dropped.height);
    taken
        .iter()
        .flat_map(|card| {
            [
                CanvasPoint::new(card.x - GAP - width, here.y),
                CanvasPoint::new(card.right() + GAP, here.y),
                CanvasPoint::new(here.x, card.y - GAP - height),
                CanvasPoint::new(here.x, card.bottom() + GAP),
            ]
        })
        .filter(|at| is_free(&CanvasRect::new(at.x, at.y, width, height), taken))
        .min_by(|a, b| {
            let far = |at: &CanvasPoint| (at.x - here.x).abs() + (at.y - here.y).abs();
            far(a).total_cmp(&far(b))
        })
        .expect("beyond the last card there is room")
}

/// Where one machine's builds stand: in a row that starts next to the machine, on a rail that
/// leads back to it. A build further along the row is further from the machine.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Row {
    /// Where the rail turns off beside the machine.
    turn: f32,
    rail: f32,
    first: f32,
}

impl Row {
    pub fn place(&self, ix: usize) -> CanvasPoint {
        CanvasPoint::new(
            self.first + ix as f32 * BUILD_PITCH,
            self.rail - RAIL_DROP - BUILD_HEIGHT,
        )
    }

    /// The corners between the machine's port and a build standing at `x`.
    pub fn corners(&self, x: f32) -> [CanvasPoint; 2] {
        [
            CanvasPoint::new(self.turn, self.rail),
            CanvasPoint::new(x - BRANCH, self.rail),
        ]
    }

    /// Everything the row covers: the way down from the port, the rail, and the builds.
    pub fn footprint(&self, machine: &CanvasRect, count: usize) -> Vec<CanvasRect> {
        let port = machine.center().y;
        let last = self.first + count.max(1) as f32 * BUILD_PITCH - (BUILD_PITCH - BUILD_WIDTH);
        vec![
            CanvasRect::new(
                self.turn - RAIL_ROOM,
                port.min(self.rail),
                RAIL_ROOM * 2.0,
                (self.rail - port).abs(),
            ),
            CanvasRect::new(
                self.turn,
                self.rail - RAIL_ROOM,
                last - self.turn,
                RAIL_ROOM * 2.0,
            ),
            CanvasRect::new(
                self.first - BRANCH - GAP,
                self.place(0).y - GAP,
                last - self.first + BRANCH + GAP * 2.0,
                BUILD_HEIGHT + RAIL_DROP + GAP,
            ),
        ]
    }

    /// Whether the rail has to squeeze between two cards on its way.
    fn is_tight(&self, taken: &[CanvasRect]) -> bool {
        let rail = CanvasRect::new(
            self.turn,
            self.rail - ROOMY,
            self.first - BRANCH - self.turn,
            ROOMY * 2.0,
        );
        !is_free(&grown(&rail, -0.1), taken)
    }

    /// The same row for a machine that was moved.
    pub fn carried(&self, from: &CanvasRect, to: &CanvasRect) -> Self {
        Self {
            // Exactly, or it would no longer fit.
            turn: to.right() + TURN,
            rail: self.rail + to.center().y - from.center().y,
            first: self.first + to.x - from.x,
        }
    }

    pub fn fits(&self, machine: &CanvasRect, count: usize, taken: &[CanvasRect]) -> bool {
        self.turn == machine.right() + TURN
            && self
                .footprint(machine, count)
                .iter()
                .all(|space| is_free(&grown(space, -0.1), taken))
    }

    /// Room for `count` builds as near to `machine` as there is, clear of everything in `taken`.
    /// Rows that start at `aligned` or further line up, which makes two machines' rows comparable.
    pub fn find(machine: &CanvasRect, count: usize, aligned: f32, taken: &[CanvasRect]) -> Self {
        let port = machine.center().y;
        let turn = machine.right() + TURN;
        let nearest = aligned.max(machine.right() + LEAD);
        let mut rails = vec![port];
        for card in taken {
            rails.extend([
                card.y - RAIL_ROOM,
                card.bottom() + RAIL_ROOM,
                card.y - ROOMY,
                card.bottom() + ROOMY,
                card.y - GAP,
                card.bottom() + GAP + BUILD_HEIGHT + RAIL_DROP,
            ]);
        }
        // Builds hang above their rail.
        let top = EDGE.min(machine.y) + BUILD_HEIGHT + RAIL_DROP;
        rails.retain(|rail| *rail >= top);
        let bottom = taken.iter().map(CanvasRect::bottom).fold(port, f32::max);
        rails.push(bottom + GAP + BUILD_HEIGHT + RAIL_DROP);
        rails.sort_by(|a, b| (a - port).abs().total_cmp(&(b - port).abs()));

        let mut starts = vec![nearest];
        starts.extend(
            taken
                .iter()
                .map(|card| card.right() + LEAD)
                .filter(|x| *x > nearest),
        );
        starts.sort_by(f32::total_cmp);
        starts.dedup();
        // Going sideways past a card is cheap, crossing to another height is not.
        const SIDEWAYS: f32 = 0.1;
        let mut best: Option<(f32, Self)> = None;
        for rail in rails {
            let height = (rail - port).abs();
            if best.is_some_and(|(cost, _)| cost <= height) {
                break;
            }
            for first in &starts {
                let cost = height + (first - nearest) * SIDEWAYS;
                if best.is_some_and(|(least, _)| least <= cost) {
                    break;
                }
                let row = Self {
                    turn,
                    rail,
                    first: *first,
                };
                if row.fits(machine, count, taken) {
                    let cost = cost + if row.is_tight(taken) { DETOUR } else { 0.0 };
                    if best.is_none_or(|(least, _)| cost < least) {
                        best = Some((cost, row));
                    }
                    break;
                }
            }
        }
        // Reached only when a card covers the machine's own port. Below everything is still free.
        best.map_or(
            Self {
                turn,
                rail: bottom + GAP + BUILD_HEIGHT + RAIL_DROP,
                first: nearest,
            },
            |(_, row)| row,
        )
    }
}
