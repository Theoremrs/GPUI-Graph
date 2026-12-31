//! Regression tests for zed-industries/gpui#1280 (`29b8dc47cc70751295ab694337b11f29908f60c4`):
//! keep small rounded and bordered quads in one primitive.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Background, BorderStyle, Bounds, Context, Edges, IntoElement, Point, Quad,
    Render, ScaledPixels, Styled as _, TestAppContext, Window, blue, canvas, linear_color_stop,
    linear_gradient, px, quad, red, size, transparent_black,
};

struct QuadPaintView {
    next_quad: Rc<RefCell<Option<gpui::PaintQuad>>>,
}

impl Render for QuadPaintView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let next_quad = self.next_quad.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if let Some(q) = next_quad.borrow().clone() {
                    window.paint_quad(q);
                }
            },
        )
        .size_full()
    }
}

#[gpui::test]
fn test_quads_split_by_interior_and_border_width(cx: &mut TestAppContext) {
    let next_quad: Rc<RefCell<Option<gpui::PaintQuad>>> = Rc::new(RefCell::new(None));
    let view_slot = next_quad.clone();
    let window = cx.add_window(move |_, _| QuadPaintView {
        next_quad: view_slot,
    });

    let filled = Background::from(red());
    let hollow = Background::from(transparent_black());

    for scale in [1., 1.25, 1.5, 2., 3.] {
        cx.simulate_window_scale_factor_change(window.into(), scale);
        let device = |value: f32| px(value / scale);

        let mut painted = |width: f32,
                           height: f32,
                           radius: f32,
                           border: [f32; 4],
                           fill: Background|
         -> Vec<Quad> {
            let [top, right, bottom, left] = border.map(device);
            *next_quad.borrow_mut() = Some(quad(
                Bounds::new(Point::default(), size(device(width), device(height))),
                device(radius),
                fill,
                Edges {
                    top,
                    right,
                    bottom,
                    left,
                },
                blue(),
                BorderStyle::Solid,
            ));
            cx.update_window(window.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                window.painted_quads()
            })
            .unwrap()
        };

        // Small interiors with room for the center can stay whole.
        for (width, height, radius, border, fill) in [
            (8., 8., 3., [1.; 4], filled),
            (24., 24., 12., [0.; 4], filled),
            (24., 24., 3., [1., 2., 3., 0.], filled),
            (24., 24., 3., [1.; 4], hollow),
            (60., 12., 6., [1.; 4], filled),
            // GPUI Graph 9px overview marker at 2x scale (18x18 device px, 2px border, 4px radius)
            (18., 18., 4., [2.; 4], filled),
        ] {
            let quads = painted(width, height, radius, border, fill);
            assert_eq!(quads.len(), 1, "scale={scale}, {width}x{height}");
            assert_eq!(quads[0].background, fill);
            assert_eq!(quads[0].border_widths.top, ScaledPixels(border[0]));
        }

        // Touching the center has the same result from every direction.
        for border in [
            [5., 1., 1., 1.],
            [1., 5., 1., 1.],
            [1., 1., 5., 1.],
            [1., 1., 1., 5.],
        ] {
            for fill in [filled, hollow] {
                let quads = painted(10., 10., 0., border, fill);
                assert_eq!(quads.len(), 1, "scale={scale}, {border:?}");
            }
        }

        // A transparent gradient must not shade the hole in a border.
        let gradient = linear_gradient(
            90.,
            linear_color_stop(red(), 0.),
            linear_color_stop(red(), 1.),
        )
        .opacity(0.);
        assert_eq!(painted(10., 10., 0., [1.; 4], gradient).len(), 4);

        // For plain strips the whole area counts, even with a tiny hole.
        assert_eq!(painted(31., 31., 0., [1.; 4], filled).len(), 1);
        assert_eq!(painted(32., 32., 0., [1.; 4], filled).len(), 5);
        assert_eq!(painted(64., 64., 0., [31.; 4], hollow).len(), 4);

        // Straddle the same threshold with the benchmark's rounded markers.
        assert_eq!(painted(37., 37., 3., [1.; 4], filled).len(), 1);
        assert_eq!(painted(38., 38., 3., [1.; 4], filled).len(), 5);

        // Large quads emit four strips. Only filled ones add an interior.
        assert_eq!(painted(64., 64., 3., [1.; 4], filled).len(), 5);
        assert_eq!(painted(64., 64., 3., [1.; 4], hollow).len(), 4);

        // A border crossing the center still needs separate strips.
        for border in [
            [7., 1., 1., 1.],
            [1., 7., 1., 1.],
            [1., 1., 7., 1.],
            [1., 1., 1., 7.],
        ] {
            assert_eq!(painted(10., 10., 0., border, filled).len(), 5, "{border:?}");
            assert_eq!(painted(10., 10., 0., border, hollow).len(), 4, "{border:?}");
        }

        // Borders that leave no interior still fill the quad with their color.
        let quads = painted(24., 4., 0., [1., 0., 4., 0.], filled);
        assert_eq!(quads.len(), 1);
        assert_eq!(quads[0].background, blue().into());
    }
}
