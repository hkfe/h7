//! The time-of-day colour palette shared by the screensaver and the TUI:
//! indigo at night, rose and gold at dawn, cyan and mint by day, pink and
//! amber at dusk.

/// Colour stops the scene drifts back and forth through.
pub type Palette = [[f64; 3]; 5];

/// Palettes for midnight, 6am, noon and 6pm; the hours between are blends.
const DAY_CYCLE: [Palette; 4] = [
    // Night: indigo, violet, blue, teal, ice.
    [
        [70.0, 60.0, 200.0],
        [120.0, 90.0, 255.0],
        [50.0, 110.0, 255.0],
        [0.0, 170.0, 220.0],
        [150.0, 220.0, 255.0],
    ],
    // Dawn: rose, peach, gold, lilac, sky.
    [
        [255.0, 120.0, 150.0],
        [255.0, 160.0, 110.0],
        [255.0, 205.0, 120.0],
        [190.0, 150.0, 255.0],
        [110.0, 170.0, 255.0],
    ],
    // Day: azure, cyan, mint, lime, sunlight.
    [
        [0.0, 150.0, 255.0],
        [0.0, 212.0, 255.0],
        [94.0, 255.0, 196.0],
        [170.0, 255.0, 140.0],
        [255.0, 240.0, 150.0],
    ],
    // Dusk: pink, coral, amber, violet, blue.
    [
        [255.0, 92.0, 205.0],
        [255.0, 120.0, 90.0],
        [255.0, 180.0, 80.0],
        [168.0, 110.0, 255.0],
        [64.0, 92.0, 255.0],
    ],
];

/// The palette for a local time of day, `hour` in 0..24.
pub fn palette_at(hour: f64) -> Palette {
    let p = hour.rem_euclid(24.0) / 6.0;
    let from = &DAY_CYCLE[p as usize % 4];
    let to = &DAY_CYCLE[(p as usize + 1) % 4];
    let f = smoothstep(0.0, 1.0, p.fract());
    std::array::from_fn(|i| std::array::from_fn(|c| from[i][c] + (to[i][c] - from[i][c]) * f))
}

pub fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cycle_stops_are_met_exactly_and_blended_between() {
        assert_eq!(palette_at(0.0), DAY_CYCLE[0]);
        assert_eq!(palette_at(12.0), DAY_CYCLE[2]);
        let halfway = palette_at(3.0);
        for (i, stop) in halfway.iter().enumerate() {
            for (c, value) in stop.iter().enumerate() {
                let expected = (DAY_CYCLE[0][i][c] + DAY_CYCLE[1][i][c]) / 2.0;
                assert!((value - expected).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn hours_outside_the_day_wrap() {
        assert_eq!(palette_at(-6.0), palette_at(18.0));
        assert_eq!(palette_at(30.0), palette_at(6.0));
    }
}
