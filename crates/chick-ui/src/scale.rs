//! Converting between logical and physical pixels.

/// A scale factor in 120ths, the unit of `wp-fractional-scale-v1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scale(u32);

const UNIT: u32 = 120;

impl Scale {
    /// Keeps the scale in a range that cannot cause absurd buffer sizes.
    pub fn from_120ths(value: u32) -> Self {
        Self(value.clamp(UNIT / 4, UNIT * 16))
    }

    pub fn from_integer(factor: i32) -> Self {
        let factor = u32::try_from(factor).unwrap_or(1).max(1);
        Self::from_120ths(factor.saturating_mul(UNIT))
    }

    /// Works out an output's scale, because `wl_output` only reports it rounded
    /// up to a whole number. `mode` is in physical pixels, before rotation.
    pub fn of_output(
        mode: Option<(i32, i32)>,
        logical: Option<(i32, i32)>,
        rotated: bool,
        integer: i32,
    ) -> Self {
        let width = mode.map(|(width, height)| if rotated { height } else { width });
        let physical = width.and_then(|width| u32::try_from(width).ok());
        let logical = logical.and_then(|(width, _)| u32::try_from(width).ok());
        match (physical, logical) {
            (Some(physical @ 1..), Some(logical @ 1..)) => {
                let scaled = u64::from(physical) * u64::from(UNIT);
                let logical = u64::from(logical);
                let value = (scaled + logical / 2) / logical;
                Self::from_120ths(u32::try_from(value).unwrap_or(u32::MAX))
            }
            _ => Self::from_integer(integer),
        }
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.0) / f64::from(UNIT)
    }

    /// The whole factor for `wl_surface.set_buffer_scale`, rounded up.
    pub fn as_integer(self) -> i32 {
        self.0.div_ceil(UNIT) as i32
    }

    /// Buffer size for a logical size. The protocol says to round half up.
    pub fn to_physical(self, logical: u32) -> u32 {
        let value =
            (u64::from(logical) * u64::from(self.0) + u64::from(UNIT / 2)) / u64::from(UNIT);
        u32::try_from(value).unwrap_or(u32::MAX).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_buffer_sizes_half_up() {
        let one_and_a_half = Scale::from_120ths(180);
        assert_eq!(one_and_a_half.to_physical(100), 150);
        assert_eq!(one_and_a_half.to_physical(3), 5);
        assert_eq!(Scale::from_120ths(150).to_physical(1537), 1921);
        assert_eq!(Scale::from_integer(2).to_physical(36), 72);
        assert_eq!(Scale::from_integer(1).to_physical(0), 1);
    }

    #[test]
    fn whole_factor_rounds_up() {
        assert_eq!(Scale::from_120ths(150).as_integer(), 2);
        assert_eq!(Scale::from_integer(2).as_integer(), 2);
    }

    #[test]
    fn finds_fractional_output_scales() {
        let of = |mode, logical, rotated| Scale::of_output(Some(mode), Some(logical), rotated, 2);
        assert_eq!(of((1920, 1080), (1920, 1080), false), Scale(120));
        assert_eq!(of((1920, 1080), (1280, 720), false), Scale(180));
        // 1366 / 1.1 is not a whole number, so the logical size was rounded.
        assert_eq!(of((1366, 768), (1242, 698), false), Scale(132));
        assert_eq!(of((1920, 1080), (720, 1280), true), Scale(180));
    }

    #[test]
    fn falls_back_to_the_whole_scale() {
        assert_eq!(Scale::of_output(None, None, false, 2), Scale(240));
        let zero = Scale::of_output(Some((0, 0)), Some((0, 0)), false, 0);
        assert_eq!(zero, Scale(120));
        assert_eq!(Scale::from_integer(-3), Scale(120));
    }
}
