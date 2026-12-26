//! Where the boxes go.

/// Finds the left edge of each box, for the left, centre and right parts.
/// `None` means that there is no room for it.
///
/// If it gets tight, the right part keeps its place, then the left, then the
/// centre. The centre moves aside before it gives up.
pub fn place(width: f32, side: f32, gap: f32, parts: [&[f32]; 3]) -> [Vec<Option<f32>>; 3] {
    let [left, center, right] = parts;

    // From the edge inwards, so that the outermost survive.
    let mut end = width - side;
    let mut right: Vec<_> = (right.iter().rev())
        .map(|&box_width| {
            let x = end - box_width;
            (x >= side).then(|| {
                end = x - gap;
                x
            })
        })
        .collect();
    right.reverse();

    let mut start = side;
    let left = (left.iter())
        .map(|&box_width| {
            let x = start;
            (x + box_width <= end).then(|| {
                start = x + box_width + gap;
                x
            })
        })
        .collect();

    let gaps = gap * center.len().saturating_sub(1) as f32;
    let total = center.iter().sum::<f32>() + gaps;
    let center = if total <= end - start {
        let mut x = ((width - total) / 2.0).clamp(start, end - total);
        let next = |&box_width: &f32| {
            let this = x;
            x += box_width + gap;
            Some(this)
        };
        center.iter().map(next).collect()
    } else {
        vec![None; center.len()]
    };
    [left, center, right]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_all_parts() {
        let [left, center, right] = place(
            200.0,
            5.0,
            2.0,
            [&[10.0, 20.0], &[19.0, 19.0], &[10.0, 30.0]],
        );
        assert_eq!(left, [Some(5.0), Some(17.0)]);
        assert_eq!(center, [Some(80.0), Some(101.0)]);
        assert_eq!(right, [Some(153.0), Some(165.0)]);
    }

    #[test]
    fn the_centre_moves_and_then_hides() {
        let center = |width| place(100.0, 0.0, 2.0, [&[50.0], &[width], &[10.0]])[1][0];
        assert_eq!(center(20.0), Some(52.0));
        assert_eq!(center(36.0), Some(52.0));
        assert_eq!(center(37.0), None);
    }

    #[test]
    fn narrow_screens_lose_boxes() {
        let [left, center, right] = place(30.0, 0.0, 2.0, [&[10.0], &[5.0], &[9.0, 15.0]]);
        assert_eq!((left, center), (vec![None], vec![None]));
        assert_eq!(right, [Some(4.0), Some(15.0)]);
        let [left, _, right] = place(10.0, 0.0, 2.0, [&[], &[], &[20.0]]);
        assert_eq!((left, right), (vec![], vec![None]));
        assert_eq!(
            place(0.0, 5.0, 2.0, [&[], &[], &[]]),
            [vec![], vec![], vec![]]
        );
    }
}
