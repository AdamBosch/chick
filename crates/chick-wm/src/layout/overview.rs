//! Where windows go in the overview: next to each other, as large as possible.

use super::Rect;

/// What to press for each window, the easiest ones first.
const LETTERS: &str = "hjklasdfgqwertyuiopzxcvbnm";

/// Positions closer than this count as the same.
const SAME: f64 = 0.5;

/// Tries to find the scale. Each one makes the mistake half as large.
const TRIES: usize = 24;

/// The letter of a window, by its place in the list. There can be more windows than
/// letters.
pub fn letter(index: usize) -> Option<char> {
    LETTERS.chars().nth(index)
}

/// Windows of these sizes in `area`, and how much smaller all of them get. They are never
/// larger than they are.
pub fn arrange_overview(sizes: &[(i32, i32)], area: Rect, gap: i32) -> (f64, Vec<Rect>) {
    // The largest ones first, because small ones fit into what is left.
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    let surface = |index: &usize| i64::from(sizes[*index].0) * i64::from(sizes[*index].1);
    order.sort_by_key(|index| std::cmp::Reverse(surface(index)));
    let sizes: Vec<(f64, f64)> = order
        .iter()
        .map(|&index| (sizes[index].0.max(1).into(), sizes[index].1.max(1).into()))
        .collect();

    let space = (f64::from(area.w), f64::from(area.h));
    let (scale, mut parts) = largest(&sizes, space, gap.into());
    center_rows(&mut parts, gap.into());

    let end = |along: fn(&Part) -> f64| parts.iter().map(along).fold(0.0, f64::max);
    let left = f64::from(area.x) + (space.0 - end(Part::right)) / 2.0;
    let top = f64::from(area.y) + (space.1 - end(Part::bottom)) / 2.0;
    let mut rects = vec![Rect::default(); parts.len()];
    for (part, index) in parts.iter().zip(order) {
        // Round the edges rather than the sizes, so that the gaps stay the same.
        let (x, y) = ((left + part.x).round(), (top + part.y).round());
        let right = (left + part.right()).round();
        let bottom = (top + part.bottom()).round();
        let size = ((right - x).max(1.0), (bottom - y).max(1.0));
        rects[index] = Rect::new(x as i32, y as i32, size.0 as i32, size.1 as i32);
    }
    (scale, rects)
}

#[derive(Debug, Clone, Copy)]
struct Part {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Part {
    fn right(&self) -> f64 {
        self.x + self.w
    }

    fn bottom(&self) -> f64 {
        self.y + self.h
    }

    /// Whether they are next to each other, or would be.
    fn shares_height(&self, other: &Self, gap: f64) -> bool {
        self.y < other.bottom() + gap && other.y < self.bottom() + gap
    }

    fn is_close(&self, other: &Self, gap: f64) -> bool {
        let across = self.x < other.right() + gap && other.x < self.right() + gap;
        across && self.shares_height(other, gap)
    }
}

/// The largest scale at which everything fits, and the result.
fn largest(sizes: &[(f64, f64)], space: (f64, f64), gap: f64) -> (f64, Vec<Part>) {
    if let Some(parts) = pack(sizes, 1.0, space, gap) {
        return (1.0, parts);
    }
    let (mut fits, mut too_large) = (0.0, 1.0);
    let mut best = None;
    for _ in 0..TRIES {
        let scale = (fits + too_large) / 2.0;
        match pack(sizes, scale, space, gap) {
            Some(parts) => (fits, best) = (scale, Some(parts)),
            None => too_large = scale,
        }
    }
    best.map(|parts| (fits, parts)).unwrap_or_else(|| {
        // Not even the gaps fit. Rather on top of each other than not at all.
        let scale = 0.01;
        let part = |&(w, h): &(f64, f64)| Part {
            x: 0.0,
            y: 0.0,
            w: w * scale,
            h: h * scale,
        };
        (scale, sizes.iter().map(part).collect())
    })
}

/// Puts each one as far up as possible, and then as far left. `None` if there is not
/// enough space.
fn pack(sizes: &[(f64, f64)], scale: f64, space: (f64, f64), gap: f64) -> Option<Vec<Part>> {
    let mut parts: Vec<Part> = Vec::with_capacity(sizes.len());
    for &(w, h) in sizes {
        let (w, h) = (w * scale, h * scale);
        // Next to one that is there already, below it, or both.
        let corners = parts.iter().flat_map(|part| {
            let (right, bottom) = (part.right() + gap, part.bottom() + gap);
            [(right, part.y), (part.x, bottom), (right, bottom)]
        });
        let mut best: Option<Part> = None;
        for (x, y) in std::iter::once((0.0, 0.0)).chain(corners) {
            let part = Part { x, y, w, h };
            let better = best.is_none_or(|best| {
                let higher = best.y - y;
                higher > SAME || (higher >= -SAME && x < best.x)
            });
            // The tiny distance is for what gets lost in calculating.
            if better
                && part.right() <= space.0 + 1e-6
                && part.bottom() <= space.1 + 1e-6
                && !parts.iter().any(|other| part.is_close(other, gap - 1e-6))
            {
                best = Some(part);
            }
        }
        parts.push(best?);
    }
    Some(parts)
}

/// Moves each row to the middle, as far as the ones next to it let it.
fn center_rows(parts: &mut [Part], gap: f64) {
    let width = parts.iter().map(Part::right).fold(0.0, f64::max);
    let mut rows: Vec<f64> = Vec::new();
    for part in parts.iter() {
        if !rows.iter().any(|y| (y - part.y).abs() < SAME) {
            rows.push(part.y);
        }
    }
    for y in rows {
        let (row, others): (Vec<Part>, Vec<Part>) =
            parts.iter().partition(|part| (part.y - y).abs() < SAME);
        let left = row.iter().map(|part| part.x).fold(width, f64::min);
        let right = row.iter().map(Part::right).fold(0.0, f64::max);
        let (mut min, mut max) = (-left, width - right);
        for part in &row {
            for other in others.iter().filter(|other| part.shares_height(other, gap)) {
                if other.x >= part.x {
                    max = max.min(other.x - gap - part.right());
                } else {
                    min = min.max(other.right() + gap - part.x);
                }
            }
        }
        let by = (width - left - right) / 2.0;
        let by = by.min(max.max(0.0)).max(min.min(0.0));
        for part in parts.iter_mut().filter(|part| (part.y - y).abs() < SAME) {
            part.x += by;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(30, 60, 1860, 990);
    const GAP: i32 = 5;

    fn arrange(sizes: &[(i32, i32)]) -> (f64, Vec<Rect>) {
        arrange_overview(sizes, AREA, GAP)
    }

    /// Everything that is true for any windows.
    fn check(sizes: &[(i32, i32)]) -> (f64, Vec<Rect>) {
        let (scale, rects) = arrange(sizes);
        assert_eq!(rects.len(), sizes.len());
        assert!(scale > 0.0 && scale <= 1.0, "{scale}");
        for (index, (rect, size)) in rects.iter().zip(sizes).enumerate() {
            assert!(AREA.covers(*rect), "{rect:?}");
            for (real, shown) in [(size.0, rect.w), (size.1, rect.h)] {
                let wanted = f64::from(real.max(1)) * scale;
                assert!((wanted - f64::from(shown)).abs() <= 1.0, "{rect:?}");
            }
            for other in &rects[..index] {
                // Rounding can take a pixel from the gap.
                let around = rect.shrink(1 - GAP, 1 - GAP);
                assert!(!around.overlaps(*other), "{rect:?} {other:?}");
            }
        }
        (scale, rects)
    }

    #[test]
    fn nothing_to_show() {
        assert!(arrange(&[]).1.is_empty());
    }

    #[test]
    fn small_ones_keep_their_size() {
        let (scale, rects) = check(&[(400, 300)]);
        assert_eq!(scale, 1.0);
        assert_eq!(rects, [AREA.centered((400, 300))]);
    }

    #[test]
    fn a_large_one_gets_smaller() {
        let (scale, rects) = check(&[(1920, 1080)]);
        assert!((scale - 990.0 / 1080.0).abs() < 1e-4, "{scale}");
        assert_eq!(rects[0].h, AREA.h);
    }

    #[test]
    fn four_the_same_make_a_grid() {
        let (_, rects) = check(&[(1910, 1040); 4]);
        assert_eq!(rects[0].y, rects[1].y);
        assert_eq!(rects[2].y, rects[3].y);
        assert_eq!(rects[0].x, rects[2].x);
        assert_eq!(rects[1].x, rects[3].x);
        assert!(rects[0].y < rects[2].y && rects[0].x < rects[1].x);
    }

    #[test]
    fn a_row_with_fewer_is_in_the_middle() {
        let (_, rects) = check(&[(1910, 1040); 3]);
        let middle = AREA.center().0;
        assert!((rects[2].center().0 - middle).abs() <= 1.0, "{rects:?}");
        assert!(rects[2].y > rects[0].y);
    }

    #[test]
    fn keeps_the_order_of_the_list() {
        let sizes = [(300, 200), (1000, 1040), (840, 520), (840, 515)];
        let (_, rects) = check(&sizes);
        // The largest one takes the corner.
        let first = rects.iter().min_by_key(|rect| (rect.y, rect.x));
        assert_eq!(first, Some(&rects[1]));
    }

    #[test]
    fn mixed_sizes_never_overlap() {
        // Not random, but without any pattern.
        let mut seed = 7_u32;
        let mut next = |from: i32, to: i32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            from + ((seed >> 16) as i32) % (to - from)
        };
        for count in 1..30 {
            let sizes: Vec<_> = (0..count)
                .map(|_| (next(40, 1920), next(40, 1080)))
                .collect();
            check(&sizes);
        }
    }

    #[test]
    fn odd_input_does_no_harm() {
        check(&[(0, 0), (-5, 20)]);
        let (scale, rects) = arrange_overview(&[(100, 100); 9], Rect::new(0, 0, 10, 10), 5);
        assert!(scale > 0.0);
        assert!(rects.iter().all(|rect| rect.w > 0 && rect.h > 0));
    }

    #[test]
    fn letters_are_different() {
        let all: Vec<char> = (0..100).map_while(letter).collect();
        assert_eq!(all.len(), 26);
        assert_eq!(all[..4], ['h', 'j', 'k', 'l']);
        assert!(('a'..='z').all(|letter| all.contains(&letter)));
    }
}
