//! From a colour temperature to the gamma table of an output.

/// The temperature of a normal screen, which leaves the colours alone.
pub const NEUTRAL: u32 = 6500;
/// In kelvin. The formula for [`white`] does not go lower.
pub const COLDEST: u32 = 10_000;
pub const WARMEST: u32 = 1700;

/// How the screen should look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// In kelvin, from [`WARMEST`] to [`COLDEST`].
    pub temperature: f64,
    /// 1 is normal, lower makes the mid-tones darker.
    pub gamma: f64,
}

impl Look {
    pub const NEUTRAL: Self = Self {
        temperature: NEUTRAL as f64,
        gamma: 1.0,
    };

    /// A look between this one (`progress` 0) and `other` (`progress` 1).
    pub fn towards(self, other: Self, progress: f64) -> Self {
        let mix = |from: f64, to: f64| from + (to - from) * progress;
        Self {
            // Equal steps of 1/T look about equally large. Equal steps of T do not.
            temperature: 1.0 / mix(1.0 / self.temperature, 1.0 / other.temperature),
            gamma: mix(self.gamma, other.gamma),
        }
    }

    /// The table for `set_gamma`: `size` values each for red, green and blue.
    pub fn table(self, size: usize) -> Vec<u16> {
        let last = size.saturating_sub(1).max(1) as f64;
        let ramp = |factor: f64| {
            (0..size).map(move |index| {
                let value = (index as f64 / last * factor).powf(1.0 / self.gamma);
                (value * f64::from(u16::MAX)).round() as u16
            })
        };
        white(self.temperature).into_iter().flat_map(ramp).collect()
    }
}

/// What white becomes at a temperature, as sRGB values from 0 to 1. The largest
/// is always 1, to keep the screen as bright as possible.
fn white(temperature: f64) -> [f64; 3] {
    let color = black_body(temperature);
    // The screen's own white is not exactly on the black body curve. Measuring
    // from the neutral temperature makes that one change nothing.
    let neutral = black_body(NEUTRAL.into());
    let relative: [f64; 3] = std::array::from_fn(|i| (color[i] / neutral[i]).max(0.0));
    let largest = relative.into_iter().fold(0.0, f64::max);
    relative.map(|value| srgb_encode(value / largest))
}

/// The colour of a glowing black body, as linear sRGB of any brightness.
///
/// Uses the cubic approximation by Kim et al. (2002), for 1667 K to 25000 K.
fn black_body(temperature: f64) -> [f64; 3] {
    let cubic = |[a, b, c, d]: [f64; 4], x: f64| ((a * x + b) * x + c) * x + d;

    let x = if temperature <= 4000.0 {
        [-0.2661239e9, -0.2343589e6, 0.8776956e3, 0.179910]
    } else {
        [-3.0258469e9, 2.1070379e6, 0.2226347e3, 0.240390]
    };
    let x = cubic(x, 1.0 / temperature);
    let y = if temperature <= 2222.0 {
        [-1.1063814, -1.34811020, 2.18555832, -0.20219683]
    } else if temperature <= 4000.0 {
        [-0.9549476, -1.37418593, 2.09137015, -0.16748867]
    } else {
        [3.0817580, -5.87338670, 3.75112997, -0.37001483]
    };
    let y = cubic(y, x);

    // CIE xyY with Y = 1 to XYZ, then to linear sRGB.
    let (x, z) = (x / y, (1.0 - x - y) / y);
    [
        3.2404542 * x - 1.5371385 - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 + 0.0415560 * z,
        0.0556434 * x - 0.2040259 + 1.0572252 * z,
    ]
}

fn srgb_encode(linear: f64) -> f64 {
    if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(temperature: f64, gamma: f64) -> Look {
        Look { temperature, gamma }
    }

    #[test]
    fn neutral_changes_nothing() {
        let ramp = [0, 257, 65535];
        let table = Look::NEUTRAL.table(256);
        for channel in table.chunks(256) {
            assert_eq!([channel[0], channel[1], channel[255]], ramp);
        }
    }

    #[test]
    fn matches_published_black_body_colors() {
        // Mitchell Charity's table, 2 degree observer: 4000 K is #ffd1a3 and
        // 3000 K is #ffb46b. Its 6500 K is slightly pink, hence the tolerance.
        for (temperature, expected) in [
            (4000.0, [255.0, 209.0, 163.0]),
            (3000.0, [255.0, 180.0, 107.0]),
        ] {
            for (value, expected) in white(temperature).into_iter().zip(expected) {
                let difference = (value - expected / 255.0).abs();
                assert!(difference < 0.04, "{temperature} K: {value}, {expected}");
            }
        }
    }

    #[test]
    fn lower_temperatures_have_less_blue() {
        let mut previous = 0.0;
        for temperature in (WARMEST..NEUTRAL).step_by(50) {
            let [red, green, blue] = white(temperature.into());
            assert!((red - 1.0).abs() < 1e-9, "{temperature} K");
            assert!(blue <= green && green <= red, "{temperature} K");
            assert!(blue >= previous, "{temperature} K");
            previous = blue;
        }
        let [red, _, blue] = white(COLDEST.into());
        assert!(red < 0.9 && blue > 0.999);
    }

    #[test]
    fn low_gamma_darkens_only_the_middle() {
        let table = look(6500.0, 0.75).table(3);
        assert_eq!(table[0], 0);
        assert!(table[1] < 30_000, "{}", table[1]);
        assert_eq!(table[2], 65535);
    }

    #[test]
    fn odd_table_sizes_work() {
        assert!(Look::NEUTRAL.table(0).is_empty());
        assert_eq!(Look::NEUTRAL.table(1), [0, 0, 0]);
    }

    #[test]
    fn moves_between_looks() {
        let (day, night) = (Look::NEUTRAL, look(4000.0, 0.5));
        assert!((day.towards(night, 0.0).temperature - 6500.0).abs() < 1e-6);
        assert!((day.towards(night, 1.0).temperature - 4000.0).abs() < 1e-6);
        let middle = day.towards(night, 0.5);
        assert!((4900.0..5000.0).contains(&middle.temperature), "{middle:?}");
        assert_eq!(middle.gamma, 0.75);
    }
}
