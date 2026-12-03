//! Plot geometry.
//!
//! Pure mapping from `(time, value)` to screen coordinates, kept free of any GUI
//! dependency so it can be unit-tested on every host.

/// Map a `(time, value)` pair into screen coordinates.
///
/// Pure and unit-tested: the scaling is where plot bugs live (inverted axis,
/// off-by-one range, NaN from a zero span), not in the painting calls.
pub fn project(
    t: f32,
    v: f32,
    t_min: f32,
    t_max: f32,
    y_min: f32,
    y_max: f32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
) -> (f32, f32) {
    let span_t = (t_max - t_min).max(f32::EPSILON);
    let span_y = (y_max - y_min).max(f32::EPSILON);
    let x = left + ((t - t_min) / span_t) * width;
    let y = top + height - ((v - y_min) / span_y) * height;
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::project;

    // A 100x100 box at (0,0), time 0..10 s, value 0..100.
    fn p(t: f32, v: f32) -> (f32, f32) {
        project(t, v, 0.0, 10.0, 0.0, 100.0, 0.0, 0.0, 100.0, 100.0)
    }

    #[test]
    fn corners_map_to_corners() {
        assert_eq!(p(0.0, 100.0), (0.0, 0.0), "oldest, hottest -> top-left");
        assert_eq!(p(10.0, 0.0), (100.0, 100.0), "newest, coldest -> bottom-right");
    }

    #[test]
    fn y_axis_is_inverted() {
        // Hotter must be higher on screen (smaller y).
        assert!(p(5.0, 80.0).1 < p(5.0, 20.0).1);
    }

    #[test]
    fn time_axis_is_monotonic() {
        let mut last = f32::MIN;
        for i in 0..=10 {
            let x = p(i as f32, 50.0).0;
            assert!(x >= last);
            last = x;
        }
    }

    #[test]
    fn zero_span_does_not_produce_nan() {
        let (x, y) = project(1.0, 5.0, 1.0, 1.0, 5.0, 5.0, 0.0, 0.0, 100.0, 100.0);
        assert!(x.is_finite() && y.is_finite());
    }
}
