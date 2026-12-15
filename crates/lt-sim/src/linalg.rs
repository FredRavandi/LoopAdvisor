//! Small dense linear algebra (no external crate).
//!
//! Matrices here are at most about 10 × 10 (state-space models and
//! least-squares normal equations), so simple algorithms are sufficient:
//!
//! - LU decomposition with partial pivoting for solving and inverting
//!   (G. H. Golub and C. F. Van Loan, *Matrix Computations*, 4th ed., 2013,
//!   §3.4).
//! - Matrix exponential by scaling and squaring with a Taylor series
//!   (C. Moler and C. Van Loan, "Nineteen dubious ways to compute the
//!   exponential of a matrix, twenty-five years later", SIAM Review 45(1),
//!   2003, method 3). The argument is scaled to a 1-norm ≤ 0.5 and 24 terms
//!   are used, which gives full double precision for these small matrices.

/// A dense row-major matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct Mat {
    rows: usize,
    cols: usize,
    data: Vec<f64>,
}

impl Mat {
    /// A zero matrix.
    pub fn zeros(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            data: vec![0.0; rows * cols],
        }
    }

    /// The identity matrix.
    pub fn identity(n: usize) -> Self {
        let mut m = Self::zeros(n, n);
        for i in 0..n {
            m.set(i, i, 1.0);
        }
        m
    }

    /// Builds a matrix from rows. All rows must have the same length; a
    /// ragged input is truncated to the shortest row.
    pub fn from_rows(rows: &[&[f64]]) -> Self {
        let cols = rows.iter().map(|r| r.len()).min().unwrap_or(0);
        let mut m = Self::zeros(rows.len(), cols);
        for (i, r) in rows.iter().enumerate() {
            for j in 0..cols {
                m.set(i, j, r[j]);
            }
        }
        m
    }

    /// Number of rows.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Number of columns.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Element (i, j).
    pub fn get(&self, i: usize, j: usize) -> f64 {
        self.data[i * self.cols + j]
    }

    /// Sets element (i, j).
    pub fn set(&mut self, i: usize, j: usize, v: f64) {
        self.data[i * self.cols + j] = v;
    }

    /// Matrix product.
    pub fn mul(&self, other: &Mat) -> Mat {
        let mut out = Mat::zeros(self.rows, other.cols);
        for i in 0..self.rows {
            for k in 0..self.cols {
                let a = self.get(i, k);
                if a == 0.0 {
                    continue;
                }
                for j in 0..other.cols {
                    out.data[i * other.cols + j] += a * other.get(k, j);
                }
            }
        }
        out
    }

    /// Matrix-vector product.
    pub fn mul_vec(&self, v: &[f64]) -> Vec<f64> {
        (0..self.rows)
            .map(|i| (0..self.cols).map(|j| self.get(i, j) * v[j]).sum())
            .collect()
    }

    /// Scales every element.
    pub fn scale(&self, s: f64) -> Mat {
        Mat {
            rows: self.rows,
            cols: self.cols,
            data: self.data.iter().map(|x| x * s).collect(),
        }
    }

    /// Element-wise sum.
    pub fn add(&self, other: &Mat) -> Mat {
        Mat {
            rows: self.rows,
            cols: self.cols,
            data: self
                .data
                .iter()
                .zip(&other.data)
                .map(|(a, b)| a + b)
                .collect(),
        }
    }

    /// Maximum absolute column sum (1-norm).
    pub fn norm1(&self) -> f64 {
        (0..self.cols)
            .map(|j| (0..self.rows).map(|i| self.get(i, j).abs()).sum::<f64>())
            .fold(0.0, f64::max)
    }

    /// Matrix exponential `e^A` (square matrices only; returns the input
    /// unchanged for a non-square matrix, which callers never pass).
    pub fn expm(&self) -> Mat {
        if self.rows != self.cols {
            return self.clone();
        }
        let n = self.rows;
        let norm = self.norm1();
        let mut s = 0u32;
        if norm > 0.5 {
            s = (norm / 0.5).log2().ceil() as u32;
        }
        let a = self.scale(1.0 / 2f64.powi(s as i32));
        let mut result = Mat::identity(n);
        let mut term = Mat::identity(n);
        for k in 1..=24 {
            term = term.mul(&a).scale(1.0 / k as f64);
            result = result.add(&term);
        }
        for _ in 0..s {
            result = result.mul(&result);
        }
        result
    }

    /// Solves `A x = b` by LU with partial pivoting. Returns `None` if the
    /// matrix is singular to working precision.
    pub fn solve(&self, b: &[f64]) -> Option<Vec<f64>> {
        let lu = Lu::new(self)?;
        Some(lu.solve(b))
    }

    /// Inverse, or `None` if singular.
    pub fn inverse(&self) -> Option<Mat> {
        let lu = Lu::new(self)?;
        let n = self.rows;
        let mut inv = Mat::zeros(n, n);
        for j in 0..n {
            let mut e = vec![0.0; n];
            e[j] = 1.0;
            let col = lu.solve(&e);
            for (i, v) in col.into_iter().enumerate() {
                inv.set(i, j, v);
            }
        }
        Some(inv)
    }
}

struct Lu {
    lu: Mat,
    perm: Vec<usize>,
}

impl Lu {
    fn new(a: &Mat) -> Option<Self> {
        if a.rows != a.cols {
            return None;
        }
        let n = a.rows;
        let mut lu = a.clone();
        let mut perm: Vec<usize> = (0..n).collect();
        let scale = a.norm1().max(f64::MIN_POSITIVE);
        for k in 0..n {
            let (p, max) = (k..n)
                .map(|i| (i, lu.get(i, k).abs()))
                .fold(
                    (k, -1.0),
                    |best, cur| if cur.1 > best.1 { cur } else { best },
                );
            if max <= 1e-14 * scale {
                return None;
            }
            if p != k {
                for j in 0..n {
                    let t = lu.get(k, j);
                    lu.set(k, j, lu.get(p, j));
                    lu.set(p, j, t);
                }
                perm.swap(k, p);
            }
            let pivot = lu.get(k, k);
            for i in (k + 1)..n {
                let f = lu.get(i, k) / pivot;
                lu.set(i, k, f);
                for j in (k + 1)..n {
                    let v = lu.get(i, j) - f * lu.get(k, j);
                    lu.set(i, j, v);
                }
            }
        }
        Some(Self { lu, perm })
    }

    fn solve(&self, b: &[f64]) -> Vec<f64> {
        let n = self.lu.rows;
        let mut x: Vec<f64> = self.perm.iter().map(|&p| b[p]).collect();
        for i in 0..n {
            for j in 0..i {
                x[i] -= self.lu.get(i, j) * x[j];
            }
        }
        for i in (0..n).rev() {
            for j in (i + 1)..n {
                x[i] -= self.lu.get(i, j) * x[j];
            }
            x[i] /= self.lu.get(i, i);
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn expm_of_diagonal_and_rotation() {
        let d = Mat::from_rows(&[&[-1.0, 0.0], &[0.0, -3.0]]);
        let e = d.scale(2.0).expm();
        assert_relative_eq!(e.get(0, 0), (-2.0f64).exp(), max_relative = 1e-13);
        assert_relative_eq!(e.get(1, 1), (-6.0f64).exp(), max_relative = 1e-13);
        // exp([[0, -t], [t, 0]]) is a rotation by t.
        let t = 7.3;
        let r = Mat::from_rows(&[&[0.0, -t], &[t, 0.0]]).expm();
        assert_relative_eq!(r.get(0, 0), t.cos(), epsilon = 1e-12);
        assert_relative_eq!(r.get(1, 0), t.sin(), epsilon = 1e-12);
    }

    #[test]
    fn solve_and_inverse() {
        let a = Mat::from_rows(&[&[0.0, 2.0, 1.0], &[1.0, 1.0, 0.0], &[3.0, 0.0, 4.0]]);
        let x = a.solve(&[6.0, 3.0, 11.0]).unwrap();
        for (xi, want) in x.iter().zip([1.0, 2.0, 2.0]) {
            assert_relative_eq!(*xi, want, epsilon = 1e-12);
        }
        let inv = a.inverse().unwrap();
        let id = a.mul(&inv);
        for i in 0..3 {
            for j in 0..3 {
                assert_relative_eq!(
                    id.get(i, j),
                    if i == j { 1.0 } else { 0.0 },
                    epsilon = 1e-12
                );
            }
        }
        let singular = Mat::from_rows(&[&[1.0, 2.0], &[2.0, 4.0]]);
        assert!(singular.solve(&[1.0, 1.0]).is_none());
    }
}
