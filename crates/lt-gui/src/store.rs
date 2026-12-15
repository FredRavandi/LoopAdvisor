//! The trend buffer: a bounded, time-ordered table of every column of the
//! open source, owned by the UI thread.
//!
//! Rows arrive in time order from the source worker. When the buffer is full
//! the oldest rows are dropped (the spool on disk keeps everything for a
//! simulated source). Lookups by time use binary search, so every query is
//! O(log n) plus the size of the answer.
//!
//! Each column also keeps the smallest and largest value of every block of
//! [`BLOCK`] rows, so that min/max decimation of a long range
//! ([`Store::decimate`]) reads about one entry per block instead of every
//! row. Rows are evicted a whole block at a time to keep blocks aligned.

use crate::worker::Row;
use lt_core::config::{LoopId, SignalId, SignalKind};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::time::SystemTime;

/// Largest memory the buffer may use, bytes (plan §7.1: ≤ 300 MB in total).
const MAX_BYTES: usize = 200 * 1024 * 1024;

/// Rows per min/max block.
pub const BLOCK: usize = 64;

/// Extremes of one block of one column.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Block {
    /// Finite values in the block.
    count: u32,
    /// Smallest value.
    lo: f64,
    /// Absolute row number of the smallest value's first occurrence.
    lo_at: u64,
    /// Largest value.
    hi: f64,
    /// Absolute row number of the largest value's first occurrence.
    hi_at: u64,
}

impl Block {
    const EMPTY: Self = Self {
        count: 0,
        lo: f64::INFINITY,
        lo_at: 0,
        hi: f64::NEG_INFINITY,
        hi_at: 0,
    };

    fn add(&mut self, v: f64, at: u64) {
        if !v.is_finite() {
            return;
        }
        self.count += 1;
        if v < self.lo {
            self.lo = v;
            self.lo_at = at;
        }
        if v > self.hi {
            self.hi = v;
            self.hi_at = at;
        }
    }
}

/// Sample-interval statistics (jitter of the source period).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Jitter {
    /// Intervals seen.
    pub count: u64,
    /// Mean interval, seconds.
    pub mean: f64,
    /// Largest interval, seconds.
    pub max: f64,
    /// Smallest interval, seconds.
    pub min: f64,
    m2: f64,
}

impl Jitter {
    fn push(&mut self, d: f64) {
        if !d.is_finite() {
            return;
        }
        self.count += 1;
        if self.count == 1 {
            self.min = d;
            self.max = d;
        } else {
            self.min = self.min.min(d);
            self.max = self.max.max(d);
        }
        // Welford's running mean and variance.
        let delta = d - self.mean;
        self.mean += delta / self.count as f64;
        self.m2 += delta * (d - self.mean);
    }

    /// Standard deviation of the interval, seconds.
    pub fn sd(&self) -> f64 {
        if self.count < 2 {
            0.0
        } else {
            (self.m2 / (self.count - 1) as f64).sqrt()
        }
    }
}

/// The buffer.
#[derive(Debug, Clone, Default)]
pub struct Store {
    columns: Vec<SignalId>,
    index: HashMap<SignalId, usize>,
    t: VecDeque<f64>,
    utc: VecDeque<SystemTime>,
    data: Vec<VecDeque<f64>>,
    /// Per column, the extremes of each block of [`BLOCK`] rows. Row `i` of
    /// the buffer is in block `i / BLOCK`, because rows are evicted in whole
    /// blocks and `dropped` is always a multiple of [`BLOCK`].
    blocks: Vec<VecDeque<Block>>,
    capacity: usize,
    jitter: Jitter,
    dropped: u64,
}

impl Store {
    /// An empty buffer for `columns`, holding about `hours` of data at
    /// `period`, within the memory limit. The capacity is a whole number of
    /// blocks; once full, the buffer holds between `capacity - BLOCK + 1`
    /// and `capacity` rows.
    pub fn new(columns: Vec<SignalId>, period: f64, hours: f64) -> Self {
        let wanted = (hours * 3600.0 / period.max(1e-3)).ceil() as usize;
        let row_bytes = 8 * (columns.len() + 3);
        let capacity = wanted
            .clamp(1000, MAX_BYTES / row_bytes.max(1))
            .div_ceil(BLOCK)
            * BLOCK;
        let index = columns
            .iter()
            .enumerate()
            .map(|(i, c)| (c.clone(), i))
            .collect();
        let n = columns.len();
        Self {
            columns,
            index,
            t: VecDeque::new(),
            utc: VecDeque::new(),
            data: vec![VecDeque::new(); n],
            blocks: vec![VecDeque::new(); n],
            capacity,
            jitter: Jitter::default(),
            dropped: 0,
        }
    }

    /// Drops all rows, keeping the columns.
    pub fn clear(&mut self) {
        self.t.clear();
        self.utc.clear();
        for c in &mut self.data {
            c.clear();
        }
        for b in &mut self.blocks {
            b.clear();
        }
        self.jitter = Jitter::default();
    }

    /// Appends rows (in time order). Rows with the wrong width or a time
    /// that goes backwards are ignored.
    pub fn push(&mut self, rows: &[Row]) {
        for r in rows {
            let t = r.t.get();
            if r.values.len() != self.columns.len() || !t.is_finite() {
                continue;
            }
            if let Some(&last) = self.t.back() {
                if t <= last {
                    continue;
                }
                self.jitter.push(t - last);
            }
            if self.t.len() >= self.capacity.max(BLOCK) {
                // Evict the oldest whole block. The front is block-aligned,
                // so the remaining blocks stay exact.
                self.t.drain(..BLOCK);
                self.utc.drain(..BLOCK);
                for c in &mut self.data {
                    c.drain(..BLOCK);
                }
                for b in &mut self.blocks {
                    b.pop_front();
                }
                self.dropped += BLOCK as u64;
            }
            let at = self.dropped + self.t.len() as u64;
            let new_block = self.t.len().is_multiple_of(BLOCK);
            self.t.push_back(t);
            self.utc.push_back(r.utc);
            for ((c, b), v) in self.data.iter_mut().zip(&mut self.blocks).zip(&r.values) {
                c.push_back(*v);
                if new_block {
                    b.push_back(Block::EMPTY);
                }
                if let Some(last) = b.back_mut() {
                    last.add(*v, at);
                }
            }
        }
    }

    /// Columns.
    pub fn columns(&self) -> &[SignalId] {
        &self.columns
    }

    /// Index of a column.
    pub fn column(&self, id: &SignalId) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// Index of a loop's signal.
    pub fn signal(&self, loop_id: &LoopId, kind: SignalKind) -> Option<usize> {
        self.column(&SignalId::new(loop_id, kind))
    }

    /// Rows held.
    pub fn len(&self) -> usize {
        self.t.len()
    }

    /// No rows.
    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }

    /// Rows the buffer can hold.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Rows dropped from the front because the buffer was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Memory allocated for the buffer, bytes (what the queues have
    /// reserved, which can exceed what they hold).
    pub fn bytes(&self) -> usize {
        self.t.capacity() * std::mem::size_of::<f64>()
            + self.utc.capacity() * std::mem::size_of::<SystemTime>()
            + self
                .data
                .iter()
                .map(|c| c.capacity() * std::mem::size_of::<f64>())
                .sum::<usize>()
            + self
                .blocks
                .iter()
                .map(|b| b.capacity() * std::mem::size_of::<Block>())
                .sum::<usize>()
    }

    /// The buffer holds its full span (within one block of the capacity).
    pub fn is_full(&self) -> bool {
        self.t.len() + BLOCK > self.capacity
    }

    /// Rows of column `c` to draw over `range` at `buckets` pixel columns:
    /// the first, smallest, largest and last finite value of each slice
    /// from [`slices`], in row order (ties go to the first occurrence).
    /// Ranges of at most `4 × buckets` rows are returned whole (finite
    /// values only).
    ///
    /// Whole blocks inside a slice are read from the block extremes, and
    /// long slices are snapped to block boundaries, so drawing the whole
    /// buffer costs about one read per block rather than one per row.
    pub fn decimate(&self, c: usize, range: Range<usize>, buckets: usize) -> Vec<usize> {
        let Some(col) = self.data.get(c) else {
            return Vec::new();
        };
        let end = range.end.min(col.len());
        let range = range.start.min(end)..end;
        let buckets = buckets.max(1);
        if range.len() <= 4 * buckets {
            return range.filter(|&i| col[i].is_finite()).collect();
        }
        let mut out = Vec::with_capacity(4 * buckets);
        for (a, e) in slices(range, buckets) {
            let Some([first, lo, hi, last]) = self.summary(c, a, e) else {
                continue;
            };
            let mut idx = [first, lo, hi, last];
            idx.sort_unstable();
            let mut prev = usize::MAX;
            for i in idx {
                if i != prev {
                    out.push(i);
                    prev = i;
                }
            }
        }
        out
    }

    /// Buffer row of an absolute row number.
    fn row_of(&self, at: u64) -> Option<usize> {
        at.checked_sub(self.dropped)
            .and_then(|d| usize::try_from(d).ok())
    }

    /// First, smallest, largest and last finite value of column `c` in
    /// `a..e`, as buffer rows; `None` if there is none.
    fn summary(&self, c: usize, a: usize, e: usize) -> Option<[usize; 4]> {
        let col = self.data.get(c)?;
        let blocks = self.blocks.get(c)?;
        let (mut lo, mut lo_at) = (f64::INFINITY, None);
        let (mut hi, mut hi_at) = (f64::NEG_INFINITY, None);
        let mut first = None;
        // The last finite row, or the start of the last block holding one.
        let mut last: Option<(usize, bool)> = None;
        let mut i = a;
        while i < e {
            if i.is_multiple_of(BLOCK) && i + BLOCK <= e {
                if let Some(b) = blocks.get(i / BLOCK).filter(|b| b.count > 0) {
                    if first.is_none() {
                        first = col
                            .range(i..i + BLOCK)
                            .position(|v| v.is_finite())
                            .map(|p| i + p);
                    }
                    last = Some((i, true));
                    if b.lo < lo {
                        lo = b.lo;
                        lo_at = self.row_of(b.lo_at);
                    }
                    if b.hi > hi {
                        hi = b.hi;
                        hi_at = self.row_of(b.hi_at);
                    }
                }
                i += BLOCK;
            } else {
                let stop = ((i / BLOCK + 1) * BLOCK).min(e);
                for (k, &v) in col.range(i..stop).enumerate() {
                    if !v.is_finite() {
                        continue;
                    }
                    let j = i + k;
                    first.get_or_insert(j);
                    last = Some((j, false));
                    if v < lo {
                        lo = v;
                        lo_at = Some(j);
                    }
                    if v > hi {
                        hi = v;
                        hi_at = Some(j);
                    }
                }
                i = stop;
            }
        }
        let first = first?;
        let last = match last? {
            (j, false) => j,
            (b, true) => col
                .range(b..b + BLOCK)
                .rposition(|v| v.is_finite())
                .map_or(first, |p| b + p),
        };
        Some([first, lo_at.unwrap_or(first), hi_at.unwrap_or(first), last])
    }

    /// Interval statistics.
    pub fn jitter(&self) -> Jitter {
        self.jitter
    }

    /// First and last time.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((*self.t.front()?, *self.t.back()?))
    }

    /// Time of row `i`.
    pub fn time(&self, i: usize) -> f64 {
        self.t.get(i).copied().unwrap_or(f64::NAN)
    }

    /// Value of column `c` at row `i` (NaN if absent).
    pub fn value(&self, c: usize, i: usize) -> f64 {
        self.data
            .get(c)
            .and_then(|col| col.get(i))
            .copied()
            .unwrap_or(f64::NAN)
    }

    /// Latest value of column `c`.
    pub fn last(&self, c: usize) -> Option<f64> {
        self.data.get(c)?.back().copied()
    }

    /// Rows with t0 ≤ t ≤ t1.
    pub fn range(&self, t0: f64, t1: f64) -> Range<usize> {
        let a = self.t.partition_point(|&t| t < t0);
        let b = self.t.partition_point(|&t| t <= t1);
        a..b.max(a)
    }

    /// The row nearest to `t`.
    pub fn nearest(&self, t: f64) -> Option<usize> {
        if self.t.is_empty() {
            return None;
        }
        let i = self.t.partition_point(|&x| x < t);
        if i == 0 {
            return Some(0);
        }
        if i >= self.t.len() {
            return Some(self.t.len() - 1);
        }
        Some(if (self.t[i] - t).abs() < (t - self.t[i - 1]).abs() {
            i
        } else {
            i - 1
        })
    }

    /// Copies column `c` over `rows`.
    pub fn slice(&self, c: usize, rows: Range<usize>) -> Vec<f64> {
        match self.data.get(c) {
            Some(col) => col.range(rows).copied().collect(),
            None => vec![f64::NAN; rows.len()],
        }
    }

    /// Copies the times over `rows`.
    pub fn times(&self, rows: Range<usize>) -> Vec<f64> {
        self.t.range(rows).copied().collect()
    }

    /// Copies whole rows (for export).
    pub fn rows(&self, rows: Range<usize>) -> Vec<Row> {
        rows.filter_map(|i| {
            Some(Row {
                t: lt_core::units::Seconds::new(*self.t.get(i)?),
                utc: *self.utc.get(i)?,
                values: self
                    .data
                    .iter()
                    .map(|c| c.get(i).copied().unwrap_or(f64::NAN))
                    .collect(),
            })
        })
        .collect()
    }
}

/// Splits `range` into `buckets` slices of nearly equal length (as
/// [`crate::plot::decimate`] does). When slices are at least two blocks
/// long, inner boundaries move to the nearest block boundary, so that a
/// slice is made of whole blocks; each slice then still covers about one
/// pixel column and every row still belongs to exactly one slice.
pub fn slices(range: Range<usize>, buckets: usize) -> Vec<(usize, usize)> {
    let n = range.len();
    let buckets = buckets.max(1);
    let snap = n / buckets >= 2 * BLOCK;
    let mut out = Vec::with_capacity(buckets);
    let mut a = range.start;
    for b in 1..=buckets {
        let mut e = range.start + b * n / buckets;
        if snap && b < buckets {
            e = ((e + BLOCK / 2) / BLOCK * BLOCK).clamp(a, range.end);
        }
        if e > a {
            out.push((a, e));
        }
        a = e;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::units::Seconds;
    use std::time::UNIX_EPOCH;

    fn cols() -> Vec<SignalId> {
        let id = LoopId("A".into());
        vec![
            SignalId::new(&id, SignalKind::Pv),
            SignalId::new(&id, SignalKind::Cv),
        ]
    }

    fn row(t: f64) -> Row {
        Row {
            t: Seconds::new(t),
            utc: UNIX_EPOCH,
            values: vec![t, -t],
        }
    }

    #[test]
    fn push_range_and_nearest() {
        let mut s = Store::new(cols(), 1.0, 1.0);
        let rows: Vec<Row> = (0..10).map(|k| row(k as f64)).collect();
        s.push(&rows);
        // Out-of-order and wrong-width rows are ignored.
        s.push(&[row(5.0)]);
        s.push(&[Row {
            t: Seconds::new(20.0),
            utc: UNIX_EPOCH,
            values: vec![1.0],
        }]);
        assert_eq!(s.len(), 10);
        assert_eq!(s.range(2.5, 6.0), 3..7);
        assert_eq!(s.range(50.0, 60.0).len(), 0);
        assert_eq!(s.nearest(3.4), Some(3));
        assert_eq!(s.nearest(3.6), Some(4));
        assert_eq!(s.nearest(-5.0), Some(0));
        assert_eq!(s.nearest(99.0), Some(9));
        assert_eq!(s.slice(1, 2..4), vec![-2.0, -3.0]);
        assert_eq!(s.last(0), Some(9.0));
        assert_eq!(s.signal(&LoopId("A".into()), SignalKind::Cv), Some(1));
        let j = s.jitter();
        assert_eq!(j.count, 9);
        assert!((j.mean - 1.0).abs() < 1e-12 && j.sd() < 1e-12);
    }

    #[test]
    fn full_buffer_drops_the_oldest_block() {
        let mut s = Store::new(cols(), 1.0, 0.0);
        let cap = s.capacity();
        assert_eq!(cap, 1024, "1000 rounded up to whole blocks");
        let rows: Vec<Row> = (0..cap + 5).map(|k| row(k as f64)).collect();
        s.push(&rows);
        assert_eq!(s.dropped(), BLOCK as u64);
        assert_eq!(s.len(), cap + 5 - BLOCK);
        assert!(s.is_full());
        let first = BLOCK as f64;
        assert_eq!(s.span(), Some((first, (cap + 4) as f64)));
        assert_eq!(s.rows(0..1)[0].values, vec![first, -first]);
        // The block extremes moved with the rows.
        assert_eq!(s.decimate(0, 0..s.len(), 1), vec![0, s.len() - 1]);
    }

    /// A small deterministic generator (no dependency needed).
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    /// The same selection by scanning every row of every slice.
    fn oracle(s: &Store, c: usize, range: Range<usize>, buckets: usize) -> Vec<usize> {
        let finite = |i: usize| s.value(c, i).is_finite();
        if range.len() <= 4 * buckets.max(1) {
            return range.filter(|&i| finite(i)).collect();
        }
        let mut out = Vec::new();
        for (a, e) in slices(range, buckets) {
            let Some(first) = (a..e).find(|&i| finite(i)) else {
                continue;
            };
            let last = (a..e).rev().find(|&i| finite(i)).unwrap_or(first);
            let (mut lo, mut hi) = (first, first);
            for i in a..e {
                let v = s.value(c, i);
                if v.is_finite() {
                    if v < s.value(c, lo) {
                        lo = i;
                    }
                    if v > s.value(c, hi) {
                        hi = i;
                    }
                }
            }
            let mut idx = vec![first, lo, hi, last];
            idx.sort_unstable();
            idx.dedup();
            out.extend(idx);
        }
        out
    }

    #[test]
    fn block_decimation_matches_a_full_scan() {
        let mut rng = Lcg(7);
        for case in 0..40 {
            let mut s = Store::new(cols(), 1.0, 0.0);
            let n = 200 + rng.below(3000) as usize;
            let rows: Vec<Row> = (0..n)
                .map(|k| {
                    // Steps, spikes, ties and gaps (NaN runs).
                    let gap = (k / 37) % 9 == 4 || rng.below(50) == 0;
                    let v = if gap {
                        f64::NAN
                    } else {
                        (rng.below(20) as f64).floor()
                    };
                    Row {
                        t: Seconds::new(k as f64),
                        utc: UNIX_EPOCH,
                        values: vec![v, if case % 5 == 0 { f64::NAN } else { -v }],
                    }
                })
                .collect();
            s.push(&rows);
            let len = s.len();
            for _ in 0..20 {
                let a = rng.below(len as u64) as usize;
                let e = a + rng.below((len - a) as u64 + 1) as usize;
                let buckets = 1 + rng.below(40) as usize;
                for c in 0..2 {
                    assert_eq!(
                        s.decimate(c, a..e, buckets),
                        oracle(&s, c, a..e, buckets),
                        "case {case}, column {c}, rows {a}..{e}, {buckets} buckets"
                    );
                }
            }
        }
    }

    #[test]
    fn short_slices_match_plot_decimate_and_long_ones_snap_to_blocks() {
        let mut s = Store::new(cols(), 1.0, 0.0);
        let rows: Vec<Row> = (0..900)
            .map(|k| {
                let v = ((k as f64) * 0.37).sin() + if k == 333 { 5.0 } else { 0.0 };
                Row {
                    t: Seconds::new(k as f64),
                    utc: UNIX_EPOCH,
                    values: vec![v, -v],
                }
            })
            .collect();
        s.push(&rows);
        // Fewer than two blocks per slice: identical to the generic decimator.
        let generic = crate::plot::decimate(|i| s.time(i), |i| s.value(0, i), 10..890, 20);
        let blocks: Vec<[f64; 2]> = s
            .decimate(0, 10..890, 20)
            .into_iter()
            .map(|i| [s.time(i), s.value(0, i)])
            .collect();
        assert_eq!(blocks, generic);
        // Long slices: inner boundaries are block multiples, the slices
        // cover the range exactly, and the spike is kept.
        let sl = slices(10..890, 3);
        assert_eq!(sl.first().map(|x| x.0), Some(10));
        assert_eq!(sl.last().map(|x| x.1), Some(890));
        for w in sl.windows(2) {
            assert_eq!(w[0].1, w[1].0);
            assert_eq!(w[0].1 % BLOCK, 0);
        }
        assert!(s.decimate(0, 10..890, 3).contains(&333));
    }
}
