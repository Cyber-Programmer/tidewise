//! Where the open list of a drop-down goes (Largest files' two filters, WBS 9.5, layout B). A pure function of four
//! numbers, so the rule can be tested at window sizes the real screens never reach: the list is never cut by the
//! window.
//!
//! - Below the button, when it fits.
//! - Else above the button, when it fits.
//! - Else slid up over the button, just far enough to fit inside the window.
//! - A list taller than the window is capped to it (and scrolls).

/// Room kept between the list and the edge of the window, and between the list and its button.
pub const EDGE: f32 = 8.0;
pub const GAP: f32 = 4.0;

/// Where the list starts (from the top of the window) and how tall it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub y: f32,
    pub height: f32,
}

/// `button_top` and `button_height`: the button, in the window's coordinates. `menu_height`: what the list asks for.
/// `window_height`: the window's.
pub fn place(
    button_top: f32,
    button_height: f32,
    menu_height: f32,
    window_height: f32,
) -> Placement {
    // The tallest list the window can hold.
    let room = (window_height - 2.0 * EDGE).max(0.0);
    let height = menu_height.min(room);
    let below = button_top + button_height + GAP;
    if below + height <= window_height - EDGE {
        return Placement { y: below, height };
    }
    let above = button_top - GAP - height;
    if above >= EDGE {
        return Placement { y: above, height };
    }
    // Slid up: the bottom of the list at the bottom edge, which is never above the top edge because `height <= room`.
    Placement {
        y: (window_height - EDGE - height).max(EDGE.min(window_height)),
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_fits_below_opens_below_with_a_gap() {
        let p = place(100.0, 44.0, 200.0, 600.0);
        assert_eq!(
            p,
            Placement {
                y: 148.0,
                height: 200.0
            }
        );
    }

    #[test]
    fn a_list_that_does_not_fit_below_opens_above_when_it_fits_there() {
        // Below: 500 + 44 + 4 + 200 = 748 > 592. Above: 500 - 4 - 200 = 296.
        let p = place(500.0, 44.0, 200.0, 600.0);
        assert_eq!(
            p,
            Placement {
                y: 296.0,
                height: 200.0
            }
        );
    }

    #[test]
    fn a_list_that_fits_neither_side_slides_up_over_its_button_and_stays_in_the_window() {
        // 928x480: the Type list is 316 high; the button is at 131..175.
        let p = place(131.0, 44.0, 316.0, 480.0);
        assert_eq!(
            p,
            Placement {
                y: 156.0,
                height: 316.0
            }
        );
        assert!(p.y >= EDGE && p.y + p.height <= 480.0 - EDGE);
    }

    #[test]
    fn a_list_taller_than_the_window_is_capped_to_it() {
        let p = place(100.0, 44.0, 900.0, 480.0);
        assert_eq!(
            p,
            Placement {
                y: EDGE,
                height: 480.0 - 2.0 * EDGE
            }
        );
    }

    #[test]
    fn a_list_that_just_fits_below_stays_below() {
        // 100 + 44 + 4 = 148; 148 + 324 = 472 = 480 - 8.
        let p = place(100.0, 44.0, 324.0, 480.0);
        assert_eq!(p.y, 148.0);
        let p = place(100.0, 44.0, 325.0, 480.0);
        assert_ne!(p.y, 148.0, "one pixel more does not fit below");
    }

    #[test]
    fn nothing_leaves_the_window_for_any_button_list_and_window() {
        for window in [200.0_f32, 480.0, 1080.0] {
            for top in (0..=window as i32).step_by(37) {
                for menu in [44.0_f32, 140.0, 316.0, 2000.0] {
                    let p = place(top as f32, 44.0, menu, window);
                    assert!(p.y >= EDGE - 0.001, "{window} {top} {menu}: {p:?}");
                    assert!(
                        p.y + p.height <= window - EDGE + 0.001,
                        "{window} {top} {menu}: {p:?}"
                    );
                    assert!(p.height <= menu + 0.001);
                }
            }
        }
    }

    #[test]
    fn a_window_too_small_for_any_list_gives_a_list_of_no_height_and_no_panic() {
        let p = place(0.0, 44.0, 100.0, 10.0);
        assert!(p.height >= 0.0);
    }
}
