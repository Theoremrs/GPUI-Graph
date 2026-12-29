//! Finds room for cards among cards that are already there.
//!
//! Nothing here moves a card someone else placed: whatever arrives later makes do with what is
//! free. Pure geometry in canvas units.

use gpui_graph::{CanvasPoint, CanvasRect};

/// The least the graph leaves between two cards.
pub const GAP: f32 = 14.0;
/// Cards keep this far from the top and left of the canvas.
const EDGE: f32 = 16.0;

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
    let mut best: Option<(f32, CanvasPoint)> = None;
    for ix in 0.. {
        let aside = ix as f32 * column * ASIDE;
        if best.is_some_and(|(cost, _)| cost <= aside) {
            break;
        }
        let x = wanted.x + ix as f32 * column;
        let heights = std::iter::once(wanted.y)
            .chain(taken.iter().map(|card| card.bottom() + GAP))
            .chain(taken.iter().map(|card| card.y - GAP - wanted.height))
            .filter(|y| *y >= EDGE);
        for y in heights {
            let cost = aside + (y - wanted.y).abs();
            let space = CanvasRect::new(x, y, wanted.width, wanted.height);
            // A hair less than the gap, so that a card exactly one gap away counts as free.
            if best.is_none_or(|(least, _)| cost < least)
                && is_free(&grown(&space, GAP - 0.1), taken)
            {
                best = Some((cost, CanvasPoint::new(x, y)));
            }
        }
    }
    best.expect("some column is empty").1
}
