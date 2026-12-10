//! Screen-edge placement in AppKit points, independent of Retina scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    #[default]
    Top,
    Left,
    Right,
    Free,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    #[default]
    Horizontal,
    VerticalLeft,
    VerticalRight,
}
impl Orientation {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::VerticalLeft | Self::VerticalRight)
    }
    pub fn is_right(self) -> bool {
        self == Self::VerticalRight
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
fn contains(r: Rect, p: (f64, f64)) -> bool {
    p.0 >= r.x && p.0 <= r.x + r.w && p.1 >= r.y && p.1 <= r.y + r.h
}
fn snapped(mut r: Rect, screen: Rect, visible: Rect, edge: Edge) -> Rect {
    match edge {
        Edge::Top => {
            r.x = screen.x + (screen.w - r.w) / 2.;
            // Float directly below the macOS menu bar / hardware notch (visibleFrame top).
            r.y = visible.y + visible.h - r.h;
        }
        Edge::Left => {
            r.x = screen.x;
            r.y = visible.y + (visible.h - r.h) / 2.;
        }
        Edge::Right => {
            r.x = screen.x + screen.w - r.w;
            r.y = visible.y + (visible.h - r.h) / 2.;
        }
        Edge::Free => {
            r.x =
                r.x.clamp(visible.x, (visible.x + visible.w - r.w).max(visible.x));
        }
    }
    if edge != Edge::Top {
        r.y =
            r.y.clamp(visible.y, (visible.y + visible.h - r.h).max(visible.y));
    }
    r
}

#[derive(Default)]
pub struct Dock {
    pub edge: Edge,
    pub orientation: Orientation,
    anchor: Option<(Rect, Rect)>,
    last_frame: Option<Rect>,
    drag_origin: Option<(Rect, (f64, f64))>,
    moving: bool,
}
impl Dock {
    #[cfg(test)]
    pub fn is_dragging(&self) -> bool {
        self.moving
    }
    pub fn set_edge(&mut self, edge: Edge) {
        self.edge = edge;
        match edge {
            Edge::Top => self.orientation = Orientation::Horizontal,
            Edge::Left => self.orientation = Orientation::VerticalLeft,
            Edge::Right => self.orientation = Orientation::VerticalRight,
            Edge::Free => {}
        }
    }
    fn finish_drag(&mut self, r: Rect, screen: Rect, visible: Rect) -> Rect {
        self.edge = Edge::Free;
        self.anchor = Some((screen, visible));
        let placed = snapped(r, screen, visible, Edge::Free);
        self.last_frame = Some(placed);
        placed
    }
    fn reposition(&self, prev: Option<Rect>, mut r: Rect, screen: Rect, visible: Rect) -> Rect {
        if self.edge == Edge::Free
            && self.orientation.is_right()
            && let Some(old) = prev
            && old.w != r.w
        {
            r.x = old.x + old.w - r.w;
        }
        snapped(r, screen, visible, self.edge)
    }
    fn observe(&mut self, r: Rect, mouse_down: bool) -> (bool, bool) {
        let resizing = self
            .last_frame
            .is_some_and(|old| old.w != r.w || old.h != r.h);
        let moved = self
            .last_frame
            .is_some_and(|old| old.x != r.x || old.y != r.y);
        // AppKit can reposition a borderless window during resize or menu tracking.
        // Only an observed mouse-held move starts a drag; never reclassify docking
        // from a programmatic frame change and an unrelated pointer location.
        if moved && !resizing && mouse_down {
            self.moving = true;
        }
        self.last_frame = Some(r);
        (resizing, moved)
    }
}
#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use objc2::{class, msg_send, runtime::AnyObject};
    use objc2_foundation::{NSPoint, NSRect};
    use std::sync::atomic::{AtomicU32, Ordering};
    static WINDOW: AtomicU32 = AtomicU32::new(0);
    pub fn register(w: &rune::WindowHandle) {
        WINDOW.store(w.window_number().unwrap_or(0), Ordering::Relaxed);
    }
    unsafe fn window() -> *mut AnyObject {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            msg_send![app,windowWithWindowNumber:WINDOW.load(Ordering::Relaxed) as isize]
        }
    }
    fn rect(r: NSRect) -> Rect {
        Rect {
            x: r.origin.x,
            y: r.origin.y,
            w: r.size.width,
            h: r.size.height,
        }
    }
    unsafe fn frame(w: *mut AnyObject) -> Rect {
        unsafe { rect(msg_send![w, frame]) }
    }
    unsafe fn screens(p: (f64, f64)) -> Option<(Rect, Rect)> {
        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            let n: usize = msg_send![screens, count];
            let mut first = None;
            for i in 0..n {
                let screen: *mut AnyObject = msg_send![screens,objectAtIndex:i];
                let f = rect(msg_send![screen, frame]);
                let v = rect(msg_send![screen, visibleFrame]);
                if first.is_none() {
                    first = Some((f, v));
                }
                if contains(f, p) {
                    return Some((f, v));
                }
            }
            first
        }
    }
    // Side docks stay shadowless: a window-server shadow traced from the
    // translucent shape smears its edge.
    unsafe fn shadow(w: *mut AnyObject, orientation: Orientation) {
        unsafe {
            let on = !orientation.is_vertical();
            let _: () = msg_send![w, setHasShadow: objc2::runtime::Bool::new(on)];
        }
    }
    unsafe fn move_to(w: *mut AnyObject, r: Rect) {
        unsafe {
            let _: () = msg_send![w,setFrameOrigin:NSPoint::new(r.x.round(),r.y.round())];
        }
    }
    pub fn place(dock: &mut Dock, edge: Edge) {
        if rune::is_headless() {
            dock.set_edge(edge);
            return;
        }
        unsafe {
            let w = window();
            if w.is_null() {
                return;
            }
            let r = frame(w);
            if let Some((screen, visible)) = screens((r.x + r.w / 2., r.y + r.h / 2.)) {
                dock.set_edge(edge);
                dock.drag_origin = None;
                dock.moving = false;
                dock.anchor = Some((screen, visible));
                shadow(w, dock.orientation);
                let r = snapped(r, screen, visible, edge);
                move_to(w, r);
                dock.last_frame = Some(r);
            }
        }
    }
    // Direct screen-space dragging via NSEvent::mouseLocation + setFrameOrigin:.
    // Unlike AppKit's performWindowDragWithEvent:, this works reliably on nonactivating
    // borderless NSPanel windows without stealing focus from the foreground app.
    pub fn drag_start(dock: &mut Dock) {
        dock.moving = true;
        if rune::is_headless() {
            return;
        }
        unsafe {
            let w = window();
            if w.is_null() {
                return;
            }
            let r = frame(w);
            let p: NSPoint = msg_send![class!(NSEvent), mouseLocation];
            dock.drag_origin = Some((r, (p.x, p.y)));
            dock.last_frame = Some(r);
        }
    }
    pub fn drag_move(dock: &mut Dock) {
        if rune::is_headless() {
            return;
        }
        let Some((start_r, (mx, my))) = dock.drag_origin else {
            return;
        };
        unsafe {
            let w = window();
            if w.is_null() {
                return;
            }
            let p: NSPoint = msg_send![class!(NSEvent), mouseLocation];
            let next = Rect {
                x: start_r.x + (p.x - mx),
                y: start_r.y + (p.y - my),
                ..start_r
            };
            move_to(w, next);
            dock.last_frame = Some(next);
        }
    }
    pub fn drag_end(dock: &mut Dock, cancelled: bool) -> bool {
        dock.moving = false;
        let origin = dock.drag_origin.take();
        if rune::is_headless() {
            return false;
        }
        unsafe {
            let w = window();
            if w.is_null() {
                return false;
            }
            if cancelled {
                if let Some((start_r, _)) = origin {
                    move_to(w, start_r);
                    dock.last_frame = Some(start_r);
                }
                return false;
            }
            let r = frame(w);
            let p: NSPoint = msg_send![class!(NSEvent), mouseLocation];
            if let Some((screen, visible)) = screens((p.x, p.y)) {
                shadow(w, dock.orientation);
                let placed = dock.finish_drag(r, screen, visible);
                move_to(w, placed);
            }
            false
        }
    }
    pub fn tick(dock: &mut Dock) -> bool {
        if rune::is_headless() || dock.drag_origin.is_some() {
            return false;
        }
        unsafe {
            let w = window();
            if w.is_null() {
                return false;
            }
            let r = frame(w);
            let buttons: usize = msg_send![class!(NSEvent), pressedMouseButtons];
            let initialized = dock.anchor.is_none();
            if initialized {
                dock.anchor = screens((r.x + r.w / 2., r.y + r.h / 2.));
            }
            let prev = dock.last_frame;
            let (resizing, moved) = dock.observe(r, buttons & 1 != 0);
            if buttons & 1 != 0 {
                return dock.moving;
            }
            let settled = dock.moving;
            if dock.moving {
                dock.moving = false;
                if let Some((screen, visible)) = screens((r.x + r.w / 2., r.y + r.h / 2.)) {
                    dock.edge = Edge::Free;
                    dock.anchor = Some((screen, visible));
                    shadow(w, dock.orientation);
                }
            }
            if (moved || resizing || settled || initialized)
                && let Some((screen, visible)) = dock.anchor
            {
                let placed = if resizing {
                    dock.reposition(prev, r, screen, visible)
                } else {
                    snapped(r, screen, visible, dock.edge)
                };
                move_to(w, placed);
                dock.last_frame = Some(placed);
            }
            false
        }
    }
}
#[cfg(target_os = "macos")]
pub use native::{drag_end, drag_move, drag_start, place, register, tick};
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn programmatic_moves_never_start_a_drag() {
        let mut dock = Dock::default();
        let r = Rect {
            x: 798.,
            y: 1028.,
            w: 324.,
            h: 52.,
        };
        dock.observe(r, false);
        dock.observe(
            Rect {
                x: 0.,
                y: 998.,
                ..r
            },
            false,
        );
        assert!(!dock.moving);
        dock.observe(
            Rect {
                x: 0.,
                y: 680.,
                h: 400.,
                ..r
            },
            true,
        );
        assert!(!dock.moving, "resize while pressed is not header dragging");
        dock.observe(
            Rect {
                x: 10.,
                y: 680.,
                h: 400.,
                ..r
            },
            true,
        );
        assert!(dock.moving, "actual mouse-held movement starts drag");
    }
    #[test]
    fn snap_negative_display_and_dock_work_area() {
        let screen = Rect {
            x: -1920.,
            y: 0.,
            w: 1920.,
            h: 1080.,
        };
        let visible = Rect {
            x: -1870.,
            y: 60.,
            w: 1870.,
            h: 996.,
        };
        let r = Rect {
            x: -1800.,
            y: 1040.,
            w: 324.,
            h: 230.,
        };
        let left = snapped(r, screen, visible, Edge::Left);
        assert_eq!((left.x, left.y), (-1920., 443.));
        let right = snapped(r, screen, visible, Edge::Right);
        assert_eq!(right.x, -324.);
        assert!(contains(screen, (-1500., 700.)));
    }
    #[test]
    fn resized_side_stays_flush_and_top_centers() {
        let s = Rect {
            x: 0.,
            y: 0.,
            w: 1920.,
            h: 1080.,
        };
        let v = Rect { h: 1055., ..s };
        for h in [52., 230.] {
            let r = Rect {
                x: 800.,
                y: 900.,
                w: 324.,
                h,
            };
            assert_eq!(snapped(r, s, v, Edge::Right).x, 1596.);
            let top = snapped(r, s, v, Edge::Top);
            assert_eq!((top.x, top.y), (798., 1055. - h));
        }
    }

    #[test]
    fn dragging_keeps_current_orientation_and_position_anywhere() {
        let s = Rect {
            x: 0.,
            y: 0.,
            w: 1920.,
            h: 1080.,
        };
        let v = Rect { h: 1055., ..s };

        for (initial_edge, expected_orientation, dropped) in [
            (
                Edge::Top,
                Orientation::Horizontal,
                Rect {
                    x: 8.,
                    y: 410.,
                    w: 336.,
                    h: 72.,
                },
            ),
            (
                Edge::Left,
                Orientation::VerticalLeft,
                Rect {
                    x: 420.,
                    y: 700.,
                    w: 96.,
                    h: 316.,
                },
            ),
            (
                Edge::Right,
                Orientation::VerticalRight,
                Rect {
                    x: 1200.,
                    y: 730.,
                    w: 96.,
                    h: 316.,
                },
            ),
        ] {
            let mut dock = Dock::default();
            dock.set_edge(initial_edge);
            assert_eq!(dock.orientation, expected_orientation);

            let placed = dock.finish_drag(dropped, s, v);
            assert_eq!(dock.edge, Edge::Free);
            assert_eq!(
                dock.orientation, expected_orientation,
                "dragging must keep current orientation"
            );
            assert_eq!((placed.x, placed.y), (dropped.x, dropped.y));

            // Explicitly choosing Float freely also keeps current orientation.
            dock.set_edge(Edge::Free);
            assert_eq!(dock.orientation, expected_orientation);
        }
    }

    #[test]
    fn floating_vertical_right_keeps_rail_anchored_on_expand_and_collapse() {
        let s = Rect {
            x: 0.,
            y: 0.,
            w: 1920.,
            h: 1080.,
        };
        let v = Rect { h: 1055., ..s };
        let mut dock = Dock::default();
        dock.set_edge(Edge::Right);

        let compact = Rect {
            x: 1200.,
            y: 400.,
            w: 96.,
            h: 316.,
        };
        dock.finish_drag(compact, s, v);

        // Expand from 96 -> 384: right edge stays at 1296 (x shifts to 912).
        let expanded_raw = Rect { w: 384., ..compact };
        let expanded = dock.reposition(Some(compact), expanded_raw, s, v);
        assert_eq!((expanded.x, expanded.y), (912., 400.));

        // Collapse from 384 -> 96: right edge stays at 1296 (x returns to 1200).
        let collapsed_raw = Rect {
            w: 96.,
            ..expanded
        };
        let collapsed = dock.reposition(Some(expanded), collapsed_raw, s, v);
        assert_eq!((collapsed.x, collapsed.y), (1200., 400.));
    }
}
