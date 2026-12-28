//! Writing PNG files, fast rather than as small as possible.
//!
//! Threads compress one band of rows each. What makes files of screens small is
//! that most pixels are like their neighbours. Then the filters of PNG leave
//! zeros, so the only repetitions looked for are runs of zeros.

use std::ops::Range;

use super::rows;

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// Bytes that share a Huffman code, more or less. Smaller blocks fit their
/// contents better, but each stores its code.
const BLOCK: usize = 1 << 18;

/// Four codes and up to 7 waiting bits fit in 64 bits.
const LONGEST_CODE: u8 = 14;
/// Of the code for the lengths of the other codes, set by the format.
const LONGEST_LENGTH_CODE: u8 = 7;

/// The bytes 0 to 255, the end of a block, and the lengths of repetitions.
const SYMBOLS: usize = 286;
const END: usize = 256;
/// The order in which the lengths of the code for lengths are stored.
const LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];
/// How much a repetition can copy at once.
const LONGEST_RUN: usize = 258;

/// Encodes rows of RGBA, without alpha if nothing is see-through.
///
/// `pixels` must have `width * height` pixels, and neither may be zero.
pub fn encode(pixels: &[[u8; 4]], width: u32, height: u32) -> Vec<u8> {
    let (columns, rows) = (width as usize, height as usize);
    let opaque = rows::bands(rows, columns * 4, |band| {
        let mut rows = pixels[band.start * columns..band.end * columns].chunks(columns);
        rows.all(|row| row.iter().fold(255, |alpha, pixel| alpha & pixel[3]) == 255)
    });
    let opaque = opaque.into_iter().all(|opaque| opaque);
    let channels = if opaque { 3 } else { 4 };
    let bands = rows::bands(rows, columns * channels, |band| {
        if opaque {
            compress_rows::<3>(pixels, columns, band)
        } else {
            compress_rows::<4>(pixels, columns, band)
        }
    });

    let length: usize = bands.iter().map(|band| band.chunk.len()).sum();
    let mut png = Vec::with_capacity(length + 100);
    png.extend(SIGNATURE);
    let mut header = [0; 13];
    header[..4].copy_from_slice(&width.to_be_bytes());
    header[4..8].copy_from_slice(&height.to_be_bytes());
    // 8 bits for each colour, which are RGB or RGBA.
    header[8] = 8;
    header[9] = if opaque { 2 } else { 6 };
    png.extend(chunk(b"IHDR", &header));
    let mut checksum = Adler::default();
    for band in bands {
        png.extend(band.chunk);
        checksum.append(&band.checksum);
    }
    // The last block, which is empty, and the checksum of everything.
    let [a, b, c, d] = checksum.value().to_be_bytes();
    png.extend(chunk(b"IDAT", &[1, 0, 0, 255, 255, a, b, c, d]));
    png.extend(chunk(b"IEND", &[]));
    png
}

/// A finished chunk with some of the rows.
struct Band {
    chunk: Vec<u8>,
    checksum: Adler,
}

fn compress_rows<const N: usize>(pixels: &[[u8; 4]], columns: usize, rows: Range<usize>) -> Band {
    // Without alpha if N is 3.
    let read = |row: usize, bytes: &mut [u8]| {
        let source = &pixels[row * columns..][..columns];
        for (bytes, pixel) in bytes.as_chunks_mut::<N>().0.iter_mut().zip(source) {
            *bytes = std::array::from_fn(|channel| pixel[channel]);
        }
    };
    // Each has a black pixel before the first one, as the filters expect.
    let length = columns * N;
    let (mut above, mut row) = (vec![0; N + length], vec![0; N + length]);
    if rows.start > 0 {
        read(rows.start - 1, &mut above[N..]);
    }

    let mut out = Bits::new(rows.len() * length / 4);
    if rows.start == 0 {
        // Of a zlib stream, with the largest window and no promises.
        out.bytes.extend([0x78, 0x01]);
    }
    let mut checksum = Adler::default();
    let mut block = Vec::with_capacity(BLOCK + length + 1);
    let mut other = vec![0; length];
    let last = rows.end - 1;
    for index in rows {
        read(index, &mut row[N..]);
        filter::<N>(&above, &row, &mut other, &mut block);
        std::mem::swap(&mut above, &mut row);
        if block.len() >= BLOCK || index == last {
            checksum.add(&block);
            out.block(&block);
            block.clear();
        }
    }
    out.align();
    Band {
        chunk: chunk(b"IDAT", &out.bytes),
        checksum,
    }
}

/// Adds the row to `result`, with the filter that is likely to compress best.
/// `space` has the length of the result, without the type of the filter.
fn filter<const N: usize>(above: &[u8], row: &[u8], space: &mut [u8], result: &mut Vec<u8>) {
    let length = space.len();
    let (left, now) = (&row[..length], &row[N..]);
    let (corner, up) = (&above[..length], &above[N..]);
    let sources = || now.iter().zip(left).zip(up).zip(corner);

    let start = result.len();
    result.resize(start + 1 + length, 0);
    let best = &mut result[start..];

    // Up, which leaves nothing where rows are the same.
    best[0] = 2;
    for ((best, now), up) in best[1..].iter_mut().zip(now).zip(up) {
        *best = now.wrapping_sub(*up);
    }
    let mut least = cost(&best[1..]);
    if least == 0 {
        return;
    }
    let mut consider = |kind: u8, space: &[u8]| {
        let cost = cost(space);
        if cost < least {
            least = cost;
            best[0] = kind;
            best[1..].copy_from_slice(space);
        }
    };
    // Sub.
    for (result, (((now, left), _), _)) in space.iter_mut().zip(sources()) {
        *result = now.wrapping_sub(*left);
    }
    consider(1, space);
    for (result, (((&now, &left), &up), &corner)) in space.iter_mut().zip(sources()) {
        *result = now.wrapping_sub(paeth(left, up, corner));
    }
    consider(4, space);
}

/// The one of the three that is nearest to `left + up - corner`.
fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let (to_a, to_b, to_c) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    let b_or_c = if to_b <= to_c { up } else { corner };
    if to_a <= to_b && to_a <= to_c {
        left
    } else {
        b_or_c
    }
}

/// How far the bytes are from zero, as a guess of how well they compress.
fn cost(bytes: &[u8]) -> u64 {
    // Sums of a part fit in 32 bits, which is faster.
    let parts = bytes.chunks(1 << 16);
    let part = |part: &[u8]| -> u32 {
        let distances = part.iter().map(|&byte| byte.cast_signed().unsigned_abs());
        distances.map(u32::from).sum()
    };
    parts.map(|bytes| u64::from(part(bytes))).sum()
}

/// Bits on their way into bytes, the lowest first.
struct Bits {
    bytes: Vec<u8>,
    waiting: u64,
    count: u32,
}

impl Bits {
    fn new(capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
            waiting: 0,
            count: 0,
        }
    }

    /// Together with [`flush`](Self::flush), not more than 57 bits at once.
    fn push(&mut self, bits: u64, count: u32) {
        self.waiting |= bits << self.count;
        self.count += count;
    }

    /// Moves whole bytes out, which leaves up to 7 bits.
    fn flush(&mut self) {
        let bytes = self.count / 8;
        let length = self.bytes.len();
        // Always copying all of them is faster.
        self.bytes.extend_from_slice(&self.waiting.to_le_bytes());
        self.bytes.truncate(length + bytes as usize);
        self.waiting = self.waiting.checked_shr(bytes * 8).unwrap_or(0);
        self.count %= 8;
    }

    /// Ends at a whole byte, through an empty block without compression.
    fn align(&mut self) {
        self.push(0, 3);
        self.count = self.count.next_multiple_of(8);
        self.flush();
        self.bytes.extend([0, 0, 255, 255]);
    }

    /// Compresses the data with a code of its own.
    fn block(&mut self, data: &[u8]) {
        let mut counts = [0; SYMBOLS];
        counts[END] = 1;
        scan(data, |part| match part {
            Part::Bytes(bytes) => count(bytes, &mut counts),
            Part::Zeros(run) => {
                counts[0] += 1;
                let whole = (run - 1) / LONGEST_RUN;
                counts[285] += whole as u32;
                let rest = (run - 1) % LONGEST_RUN;
                if rest >= 3 {
                    counts[run_symbol(rest).0] += 1;
                } else {
                    counts[0] += rest as u32;
                }
            }
        });
        let codes = codes::<SYMBOLS>(&counts, LONGEST_CODE);
        self.header(&codes);

        let code = |symbol: usize| {
            let (bits, length) = codes[symbol];
            (u64::from(bits), u32::from(length))
        };
        scan(data, |part| match part {
            Part::Bytes(bytes) => {
                let (groups, rest) = bytes.as_chunks::<4>();
                for group in groups {
                    for &byte in group {
                        let (bits, length) = code(byte.into());
                        self.push(bits, length);
                    }
                    self.flush();
                }
                for &byte in rest {
                    let (bits, length) = code(byte.into());
                    self.push(bits, length);
                }
                self.flush();
            }
            // One zero, and repetitions of the byte before. That distance has
            // the only code for distances, a single 0.
            Part::Zeros(run) => {
                let (zero, zero_length) = code(0);
                self.push(zero, zero_length);
                let (bits, length) = code(285);
                for _ in 0..(run - 1) / LONGEST_RUN {
                    self.flush();
                    self.push(bits, length + 1);
                }
                self.flush();
                let rest = (run - 1) % LONGEST_RUN;
                if rest >= 3 {
                    let (symbol, extra, extra_length) = run_symbol(rest);
                    let (bits, length) = code(symbol);
                    self.push(bits, length);
                    self.push(extra, extra_length + 1);
                } else {
                    (0..rest).for_each(|_| self.push(zero, zero_length));
                }
                self.flush();
            }
        });
        let (bits, length) = code(END);
        self.push(bits, length);
        self.flush();
    }

    /// The start of a block, with the lengths of its codes.
    fn header(&mut self, codes: &[(u16, u8); SYMBOLS]) {
        // The code for distances follows, with its single length of 1.
        let lengths = codes.iter().map(|code| code.1).chain([1]);
        let lengths: Vec<u8> = lengths.collect();
        // Runs of zeros are the only ones worth shortening: (symbol, extra bits,
        // how many of these).
        let mut parts = Vec::new();
        for same in lengths.chunk_by(|a, b| a == b) {
            let mut left = same.len();
            while same[0] == 0 && left >= 3 {
                let run = left.min(138);
                parts.push(match run {
                    3..=10 => (17, run as u64 - 3, 3),
                    _ => (18, run as u64 - 11, 7),
                });
                left -= run;
            }
            parts.extend((0..left).map(|_| (usize::from(same[0]), 0, 0)));
        }
        let mut counts = [0; 19];
        parts.iter().for_each(|part| counts[part.0] += 1);
        let length_codes = self::codes::<19>(&counts, LONGEST_LENGTH_CODE);

        // Not the last block, and with its own codes.
        self.push(0b100, 3);
        self.push(SYMBOLS as u64 - 257, 5);
        self.push(0, 5);
        self.push(LENGTH_ORDER.len() as u64 - 4, 4);
        self.flush();
        for symbol in LENGTH_ORDER {
            self.push(length_codes[symbol].1.into(), 3);
            self.flush();
        }
        for (symbol, extra, extra_length) in parts {
            let (bits, length) = length_codes[symbol];
            self.push(bits.into(), length.into());
            self.push(extra, extra_length);
            self.flush();
        }
    }
}

enum Part<'a> {
    Bytes(&'a [u8]),
    /// How many. At least 8.
    Zeros(usize),
}

/// Splits data into runs of zeros and the rest. May miss short runs.
fn scan(data: &[u8], mut found: impl FnMut(Part)) {
    let is_zero = |byte: &u8| *byte == 0;
    let mut start = 0;
    let mut position = 0;
    while let Some(word) = data[position..].first_chunk::<8>() {
        if *word != [0; 8] {
            position += 8;
            continue;
        }
        let before = data[start..position].iter().rev();
        let first = position - before.take_while(|byte| is_zero(byte)).count();
        if first > start {
            found(Part::Bytes(&data[start..first]));
        }
        let words = data[position..].as_chunks::<8>().0.iter();
        position += words.take_while(|word| **word == [0; 8]).count() * 8;
        position += data[position..]
            .iter()
            .take_while(|byte| is_zero(byte))
            .count();
        found(Part::Zeros(position - first));
        start = position;
    }
    if start < data.len() {
        found(Part::Bytes(&data[start..]));
    }
}

/// Counts in four tables, because waiting for the last change of the same
/// number is slow.
fn count(bytes: &[u8], counts: &mut [u32; SYMBOLS]) {
    if bytes.len() < 1024 {
        bytes
            .iter()
            .for_each(|&byte| counts[usize::from(byte)] += 1);
        return;
    }
    let mut tables = [[0_u32; 256]; 4];
    let (groups, rest) = bytes.as_chunks::<4>();
    for group in groups {
        for (table, &byte) in tables.iter_mut().zip(group) {
            table[usize::from(byte)] += 1;
        }
    }
    rest.iter()
        .for_each(|&byte| tables[0][usize::from(byte)] += 1);
    for table in tables {
        counts
            .iter_mut()
            .zip(table)
            .for_each(|(sum, count)| *sum += count);
    }
}

/// The symbol for repeating 3 to 257 bytes, with its extra bits and how many
/// these are.
fn run_symbol(length: usize) -> (usize, u64, u32) {
    let value = length - 3;
    if value < 8 {
        return (257 + value, 0, 0);
    }
    // Four symbols for each power of two.
    let extra = value.ilog2() - 2;
    let symbol = 257 + 4 * extra as usize + (value >> extra);
    (symbol, (value & ((1 << extra) - 1)) as u64, extra)
}

/// Huffman codes as bits and their count, for how often each symbol occurs.
fn codes<const N: usize>(counts: &[u32; N], longest: u8) -> [(u16, u8); N] {
    let mut counts = *counts;
    // A code with a single symbol is not allowed everywhere.
    for symbol in 0..2 {
        if counts.iter().filter(|&&count| count > 0).count() < 2 {
            counts[symbol] = counts[symbol].max(1);
        }
    }
    let lengths = loop {
        let lengths = code_lengths(&counts);
        if lengths.iter().all(|&length| length <= longest) {
            break lengths;
        }
        // Rarely needed. More equal counts give more equal lengths.
        for count in counts.iter_mut().filter(|count| **count > 0) {
            *count = *count / 2 + 1;
        }
    };

    let mut codes = [(0, 0); N];
    let mut next = 0_u16;
    for length in 1..=longest {
        next <<= 1;
        for (code, _) in codes
            .iter_mut()
            .zip(lengths)
            .filter(|(_, own)| *own == length)
        {
            // Stored with the first bit lowest.
            *code = (next.reverse_bits() >> (16 - length), length);
            next += 1;
        }
    }
    codes
}

/// The best lengths, without a limit. Zero for symbols that do not occur.
fn code_lengths<const N: usize>(counts: &[u32; N]) -> [u8; N] {
    let mut leaves: Vec<usize> = (0..N).filter(|&symbol| counts[symbol] > 0).collect();
    leaves.sort_unstable_by_key(|&symbol| counts[symbol]);

    // Joins the two rarest nodes until one is left. Joined nodes come out in
    // order, so the rarest is always first in one of the two lists.
    let total = leaves.len();
    let mut weights: Vec<u64> = leaves.iter().map(|&s| u64::from(counts[s])).collect();
    let mut parents = vec![0; 2 * total - 1];
    let (mut leaf, mut joined) = (0, total);
    for node in total..2 * total - 1 {
        let mut weight = 0;
        for _ in 0..2 {
            let take_leaf = leaf < total && (joined == node || weights[leaf] <= weights[joined]);
            let rarest = if take_leaf { &mut leaf } else { &mut joined };
            weight += weights[*rarest];
            parents[*rarest] = node;
            *rarest += 1;
        }
        weights.push(weight);
    }
    // From the root down.
    let mut depths = vec![0_u8; 2 * total - 1];
    for node in (0..2 * total - 2).rev() {
        depths[node] = depths[parents[node]].saturating_add(1);
    }
    let mut lengths = [0; N];
    for (symbol, depth) in leaves.into_iter().zip(depths) {
        lengths[symbol] = depth;
    }
    lengths
}

/// A part of the file, with its length and checksum.
fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(data.len() + 12);
    // Pictures have less than 2 GB, and compressing hardly adds to that.
    chunk.extend((data.len() as u32).to_be_bytes());
    chunk.extend(kind);
    chunk.extend(data);
    let checksum = crc(&chunk[4..]);
    chunk.extend(checksum.to_be_bytes());
    chunk
}

/// What a byte does to the checksum, if 0 to 7 other bytes follow it.
static CRC: [[u32; 256]; 8] = {
    let mut tables = [[0; 256]; 8];
    let mut byte = 0;
    while byte < 256 {
        let mut value = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            value = (value >> 1) ^ if value & 1 == 1 { 0xedb8_8320 } else { 0 };
            bit += 1;
        }
        tables[0][byte] = value;
        byte += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut byte = 0;
        while byte < 256 {
            let value = tables[table - 1][byte];
            tables[table][byte] = (value >> 8) ^ tables[0][(value & 255) as usize];
            byte += 1;
        }
        table += 1;
    }
    tables
};

fn crc(bytes: &[u8]) -> u32 {
    let (words, rest) = bytes.as_chunks::<8>();
    let mut value = u32::MAX;
    for word in words {
        let word = u64::from_le_bytes(*word) ^ u64::from(value);
        value = 0;
        for (table, byte) in CRC.iter().rev().zip(word.to_le_bytes()) {
            value ^= table[usize::from(byte)];
        }
    }
    for &byte in rest {
        value = (value >> 8) ^ CRC[0][usize::from(value as u8 ^ byte)];
    }
    !value
}

/// The checksum of zlib, which can be put together from parts.
struct Adler {
    sum: u32,
    /// The sum of all sums.
    sums: u32,
    length: u64,
}

impl Default for Adler {
    fn default() -> Self {
        Self {
            sum: 1,
            sums: 0,
            length: 0,
        }
    }
}

impl Adler {
    const MODULUS: u32 = 65521;

    fn add(&mut self, bytes: &[u8]) {
        // As many as fit in 32 bits.
        for part in bytes.chunks(5536) {
            let (groups, rest) = part.as_chunks::<16>();
            for group in groups {
                self.sums += 16 * self.sum;
                let weighted = (1..=16).rev().zip(group);
                self.sums += weighted
                    .map(|(weight, &b)| weight * u32::from(b))
                    .sum::<u32>();
                self.sum += group.iter().map(|&b| u32::from(b)).sum::<u32>();
            }
            for &byte in rest {
                self.sum += u32::from(byte);
                self.sums += self.sum;
            }
            self.sum %= Self::MODULUS;
            self.sums %= Self::MODULUS;
        }
        self.length += bytes.len() as u64;
    }

    /// Continues with what the other has seen.
    fn append(&mut self, other: &Self) {
        let modulus = u64::from(Self::MODULUS);
        // The other started at 1 instead of at this sum.
        let before = u64::from(self.sum) + modulus - 1;
        let sums = u64::from(self.sums) + u64::from(other.sums) + other.length % modulus * before;
        self.sums = (sums % modulus) as u32;
        self.sum = ((before + u64::from(other.sum)) % modulus) as u32;
        self.length += other.length;
    }

    fn value(&self) -> u32 {
        self.sums << 16 | self.sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(pixels: &[[u8; 4]], width: usize) -> usize {
        let height = pixels.len() / width;
        let png = encode(pixels, width as u32, height as u32);
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!(
            (image.width(), image.height()),
            (width as u32, height as u32)
        );
        assert!(image.to_rgba8().as_raw() == pixels.as_flattened());
        png.len()
    }

    /// The same numbers each time.
    fn noise() -> impl Iterator<Item = u8> {
        let next = |value: &u64| Some(value.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1));
        std::iter::successors(Some(1), next).map(|value| (value >> 56) as u8)
    }

    #[test]
    fn can_be_read_again() {
        let mut noise = noise();
        let mut next = || noise.next().unwrap();
        for (width, height) in [(1, 1), (3, 1), (1, 9), (700, 900), (4099, 130)] {
            let count = width * height;
            // Nothing repeats, one colour, and in between.
            let random: Vec<_> = (0..count).map(|_| [next(), next(), next(), 255]).collect();
            check(&random, width);
            check(&vec![[9, 9, 9, 255]; count], width);
            let see_through: Vec<_> = (0..count).map(|_| [next(), 0, 0, next()]).collect();
            check(&see_through, width);
            let screen: Vec<_> = (0..count)
                .map(|i| {
                    [
                        (i / 40 % 7) as u8,
                        0,
                        if next() > 250 { 200 } else { 30 },
                        255,
                    ]
                })
                .collect();
            check(&screen, width);
        }
        assert!(check(&vec![[9, 9, 9, 255]; 1 << 20], 1 << 10) < 10_000);
    }

    #[test]
    fn handles_runs_of_all_lengths() {
        for length in (1..600).chain([5000]) {
            let mut row = vec![[0, 0, 0, 255]; length];
            row.push([1, 2, 3, 255]);
            check(&row, length + 1);
        }
    }

    #[test]
    fn limits_the_length_of_codes() {
        // Fibonacci numbers give the longest codes.
        let mut counts = [0; 40];
        (counts[0], counts[1]) = (1, 1);
        for i in 2..40 {
            counts[i] = counts[i - 1] + counts[i - 2];
        }
        for longest in [7, 14] {
            let codes = codes(&counts, longest);
            assert!(codes.iter().all(|code| (1..=longest).contains(&code.1)));
            // It uses all combinations of bits, and none twice.
            let used: u32 = codes.iter().map(|code| 1 << (longest - code.1)).sum();
            assert_eq!(used, 1 << longest);
        }
    }

    #[test]
    fn computes_checksums() {
        assert_eq!(crc(b"123456789"), 0xcbf4_3926);
        let bytes: Vec<u8> = noise().take(20_000).chain([255; 20_000]).collect();
        let mut whole = Adler::default();
        whole.add(b"Wikipedia");
        assert_eq!(whole.value(), 0x11e6_0398);
        whole.add(&bytes);
        let mut parts = Adler::default();
        for part in [&b"Wikipedia"[..], &bytes[..777], &bytes[777..]] {
            let mut own = Adler::default();
            own.add(part);
            parts.append(&own);
        }
        assert_eq!(parts.value(), whole.value());
    }
}
