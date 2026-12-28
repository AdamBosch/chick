//! Working on the rows of a picture with several threads.

use std::ops::Range;
use std::panic::resume_unwind;
use std::thread;

/// More hardly help, as memory is the limit then.
const MAX_THREADS: usize = 8;

/// Work for less than this many bytes is not worth another thread.
const WORTH_A_THREAD: usize = 1 << 18;

/// Into how many parts to divide the work.
fn threads(bytes: usize) -> usize {
    let useful = (bytes / WORTH_A_THREAD).clamp(1, MAX_THREADS);
    // Asking takes a while, because it reads files.
    if useful == 1 {
        return 1;
    }
    thread::available_parallelism()
        .map_or(1, usize::from)
        .min(useful)
}

/// Calls `write` with the number of each row and its bytes.
pub fn for_each(bytes: &mut [u8], row_length: usize, write: impl Fn(usize, &mut [u8]) + Sync) {
    if bytes.is_empty() || row_length == 0 {
        return;
    }
    let rows = (bytes.len() / row_length).div_ceil(threads(bytes.len()));
    let write_band = |first: usize, band: &mut [u8]| {
        for (row, bytes) in (first..).zip(band.chunks_exact_mut(row_length)) {
            write(row, bytes);
        }
    };
    thread::scope(|scope| {
        let (here, others) = bytes.split_at_mut((rows * row_length).min(bytes.len()));
        for (index, band) in others.chunks_mut(rows * row_length).enumerate() {
            let write_band = &write_band;
            scope.spawn(move || write_band((index + 1) * rows, band));
        }
        write_band(0, here);
    });
}

/// Calls `work` with bands of the rows, and returns the results from top to
/// bottom. `row_length` is in bytes.
pub fn bands<T: Send>(
    rows: usize,
    row_length: usize,
    work: impl Fn(Range<usize>) -> T + Sync,
) -> Vec<T> {
    let band = rows.div_ceil(threads(rows * row_length)).max(1);
    let work = &|first: usize| work(first..(first + band).min(rows));
    thread::scope(|scope| {
        let others = (band..rows).step_by(band);
        let others: Vec<_> = others
            .map(|first| scope.spawn(move || work(first)))
            .collect();
        let mut results = vec![work(0)];
        for thread in others {
            results.push(thread.join().unwrap_or_else(|panic| resume_unwind(panic)));
        }
        results
    })
}
