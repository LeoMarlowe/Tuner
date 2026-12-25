//! Zero-allocation iterative radix-2 Cooley-Tukey FFT/IFFT for real-time convolution and spectrum analysis.

use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, Default)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    #[inline]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    pub const fn zero() -> Self {
        Self { re: 0.0, im: 0.0 }
    }

    #[inline]
    pub fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    pub fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }

    #[inline]
    pub fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }

    #[inline]
    pub fn norm_sq(self) -> f32 {
        self.re * self.re + self.im * self.im
    }
}

/// Precomputed bit-reversal & twiddle factors for a power-of-two FFT size `N`.
#[derive(Clone)]
pub struct FftPlan {
    size: usize,
    bit_rev: Vec<usize>,
    twiddles_fwd: Vec<Complex>,
    twiddles_inv: Vec<Complex>,
}

impl FftPlan {
    pub fn new(size: usize) -> Self {
        assert!(size.is_power_of_two() && size >= 2);
        let bits = size.trailing_zeros();
        let mut bit_rev = vec![0usize; size];
        for (i, slot) in bit_rev.iter_mut().enumerate() {
            *slot = i.reverse_bits() >> (usize::BITS - bits);
        }

        let half = size / 2;
        let mut twiddles_fwd = Vec::with_capacity(half);
        let mut twiddles_inv = Vec::with_capacity(half);
        for k in 0..half {
            let angle = TAU * (k as f32) / (size as f32);
            let (s, c) = angle.sin_cos();
            twiddles_fwd.push(Complex::new(c, -s));
            twiddles_inv.push(Complex::new(c, s));
        }

        Self {
            size,
            bit_rev,
            twiddles_fwd,
            twiddles_inv,
        }
    }

    #[inline]
    pub fn size(&self) -> usize {
        self.size
    }

    #[inline]
    pub fn forward(&self, buf: &mut [Complex]) {
        self.transform(buf, false);
    }

    #[inline]
    pub fn inverse(&self, buf: &mut [Complex]) {
        self.transform(buf, true);
        let inv_n = 1.0 / (self.size as f32);
        for c in buf.iter_mut() {
            c.re *= inv_n;
            c.im *= inv_n;
        }
    }

    fn transform(&self, buf: &mut [Complex], inverse: bool) {
        let n = self.size;
        debug_assert_eq!(buf.len(), n);

        for i in 0..n {
            let j = self.bit_rev[i];
            if i < j {
                buf.swap(i, j);
            }
        }

        let twiddles = if inverse {
            &self.twiddles_inv
        } else {
            &self.twiddles_fwd
        };

        let mut len = 2;
        while len <= n {
            let half = len >> 1;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for j in 0..half {
                    let w = twiddles[j * step];
                    let u = buf[start + j];
                    let v = buf[start + j + half].mul(w);
                    buf[start + j] = u.add(v);
                    buf[start + j + half] = u.sub(v);
                }
            }
            len <<= 1;
        }
    }
}
