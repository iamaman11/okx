//! Single centered bivariate moment state for causal rolling Pearson and
//! train-prefix OLS. No I/O, no implicit source alignment or fitted model.

/// Centered Welford/Chan covariance. Existing rolling windows own their
/// observation lifetime and periodic rebase policy; the moments only own
/// numerical arithmetic. The add/remove operations deliberately preserve
/// the former `query_plan::SlidingPearson` calculation order.
#[derive(Default, Debug)]
pub(crate) struct OnlineBivariateMoments {
    pub(crate) n: usize,
    pub(crate) mean_x: f64,
    pub(crate) mean_y: f64,
    pub(crate) m2_x: f64,
    pub(crate) m2_y: f64,
    pub(crate) covariance: f64,
}

impl OnlineBivariateMoments {
    pub(crate) fn add(&mut self, x: f64, y: f64) {
        self.n += 1;
        let n = self.n as f64;
        let dx = x - self.mean_x;
        let dy = y - self.mean_y;
        self.mean_x += dx / n;
        self.mean_y += dy / n;
        self.m2_x += dx * (x - self.mean_x);
        self.m2_y += dy * (y - self.mean_y);
        self.covariance += dx * (y - self.mean_y);
    }

    pub(crate) fn remove(&mut self, x: f64, y: f64) {
        if self.n <= 1 {
            *self = Self::default();
            return;
        }
        let next_n = (self.n - 1) as f64;
        let dx = x - self.mean_x;
        let dy = y - self.mean_y;
        let next_mean_x = self.mean_x - dx / next_n;
        let next_mean_y = self.mean_y - dy / next_n;
        self.m2_x -= dx * (x - next_mean_x);
        self.m2_y -= dy * (y - next_mean_y);
        self.covariance -= dx * (y - next_mean_y);
        self.n -= 1;
        self.mean_x = next_mean_x;
        self.mean_y = next_mean_y;
    }

    /// OLS of y on x. Callers own sample/variance admission and policy.
    pub(crate) fn linear_coefficients(&self) -> (f64, f64) {
        let beta = self.covariance / self.m2_x;
        let alpha = self.mean_y - beta * self.mean_x;
        (alpha, beta)
    }

    pub(crate) fn coefficient(&self) -> Option<f64> {
        if self.m2_x <= 0.0 || self.m2_y <= 0.0 {
            return None;
        }
        let denominator = self.m2_x.sqrt() * self.m2_y.sqrt();
        let correlation = self.covariance / denominator;
        if correlation.is_finite() && correlation.abs() <= 1.000_001 {
            Some(correlation.clamp(-1.0, 1.0))
        } else {
            None
        }
    }

    /// Used by bounded model fitting to fail closed on numerical overflow;
    /// existing rolling Pearson preserves its established nullable behavior.
    pub(crate) fn is_finite(&self) -> bool {
        [
            self.mean_x,
            self.mean_y,
            self.m2_x,
            self.m2_y,
            self.covariance,
        ]
        .into_iter()
        .all(f64::is_finite)
    }
}
