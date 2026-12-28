//! Applies the camera zoom to a node's whole subtree.

use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window,
};

/// Lays out and paints `child` with the window's rem size multiplied by `scale`.
///
/// Type, spacing, icons, and hit areas built from rem-based helpers all follow the same camera
/// factor as node positions, so a node keeps its proportions and wrapping at every zoom.
pub(crate) struct Scaled {
    child: AnyElement,
    scale: f32,
}

pub(crate) fn scaled(scale: f32, child: impl IntoElement) -> Scaled {
    Scaled {
        child: child.into_any_element(),
        scale,
    }
}

impl Element for Scaled {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let rem = window.rem_size() * self.scale;
        let layout =
            window.with_rem_size(Some(rem), |window| self.child.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size() * self.scale;
        window.with_rem_size(Some(rem), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size() * self.scale;
        window.with_rem_size(Some(rem), |window| self.child.paint(window, cx));
    }
}
