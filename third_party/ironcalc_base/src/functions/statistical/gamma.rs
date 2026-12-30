use statrs::distribution::{Continuous, ContinuousCDF, Gamma};
use statrs::function::gamma::{gamma, gamma_lr, gamma_ur, ln_gamma};

use crate::expressions::types::CellReferenceIndex;
use crate::{
    calc_result::CalcResult, expressions::parser::Node, expressions::token::Error, model::Model,
};

impl<'a> Model<'a> {
    pub(crate) fn fn_gamma(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let x = match self.get_number(&args[0], cell) {
            Ok(f) => f,
            Err(s) => return s,
        };
        if x < 0.0 && x.floor() == x {
            return CalcResult::Error {
                error: Error::NUM,
                origin: cell,
                message: "Invalid parameter for Gamma function".to_string(),
            };
        }
        // EGRET PATCH (gamma-whole): a whole number n from 1 to 171 is (n-1)!, correctly rounded and
        // shared with FACT, so =GAMMA(5)=24 and =GAMMA(171)=FACT(170) hold (EGRET_PATCHES.md).
        let result = if x.fract() == 0.0 && (1.0..=171.0).contains(&x) {
            crate::functions::math_and_trigonometry::factorial(x - 1.0)
        } else {
            gamma(x)
        };
        if result.is_nan() || result.is_infinite() {
            return CalcResult::Error {
                error: Error::NUM,
                origin: cell,
                message: "Invalid parameter for Gamma function".to_string(),
            };
        }
        CalcResult::Number(result)
    }

    pub(crate) fn fn_gamma_dist(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        // GAMMA.DIST(x, alpha, beta, cumulative)
        if args.len() != 4 {
            return CalcResult::new_args_number_error(cell);
        }

        let x = match self.get_number(&args[0], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let alpha = match self.get_number(&args[1], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let beta_scale = match self.get_number(&args[2], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };

        let cumulative = match self.get_boolean(&args[3], cell) {
            Ok(b) => b,
            Err(e) => return e,
        };

        if x < 0.0 {
            return CalcResult::new_error(
                Error::NUM,
                cell,
                "x must be >= 0 in GAMMA.DIST".to_string(),
            );
        }
        if alpha <= 0.0 || beta_scale <= 0.0 {
            return CalcResult::new_error(
                Error::NUM,
                cell,
                "alpha and beta must be > 0 in GAMMA.DIST".to_string(),
            );
        }

        let rate = 1.0 / beta_scale;

        let dist = match Gamma::new(alpha, rate) {
            Ok(d) => d,
            Err(_) => {
                return CalcResult::new_error(
                    Error::NUM,
                    cell,
                    "Invalid parameters for Gamma distribution".to_string(),
                )
            }
        };

        let result = if cumulative { dist.cdf(x) } else { dist.pdf(x) };

        if result.is_nan() || result.is_infinite() {
            return CalcResult::new_error(
                Error::NUM,
                cell,
                "Invalid result for GAMMA.DIST".to_string(),
            );
        }

        CalcResult::Number(result)
    }

    pub(crate) fn fn_gamma_inv(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        // GAMMA.INV(probability, alpha, beta)
        if args.len() != 3 {
            return CalcResult::new_args_number_error(cell);
        }

        let p = match self.get_number(&args[0], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let alpha = match self.get_number(&args[1], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let beta_scale = match self.get_number(&args[2], cell) {
            Ok(f) => f,
            Err(e) => return e,
        };

        if !(0.0..=1.0).contains(&p) {
            return CalcResult::new_error(
                Error::NUM,
                cell,
                "probability must be in [0,1] in GAMMA.INV".to_string(),
            );
        }

        if alpha <= 0.0 || beta_scale <= 0.0 {
            return CalcResult::new_error(
                Error::NUM,
                cell,
                "alpha and beta must be > 0 in GAMMA.INV".to_string(),
            );
        }

        // EGRET PATCH (gamma-inv-relative): see `gamma_inverse` (EGRET_PATCHES.md).
        match gamma_inverse(alpha, p, false) {
            Some(x) if (x * beta_scale).is_finite() => CalcResult::Number(x * beta_scale),
            _ => CalcResult::new_error(
                Error::NUM,
                cell,
                "Invalid result for GAMMA.INV".to_string(),
            ),
        }
    }

    pub(crate) fn fn_gamma_ln(&mut self, args: &[Node], cell: CellReferenceIndex) -> CalcResult {
        if args.len() != 1 {
            return CalcResult::new_args_number_error(cell);
        }
        let x = match self.get_number(&args[0], cell) {
            Ok(f) => f,
            Err(s) => return s,
        };
        if x < 0.0 {
            return CalcResult::Error {
                error: Error::NUM,
                origin: cell,
                message: "Invalid parameter for Gamma function".to_string(),
            };
        }
        let result = ln_gamma(x);
        if result.is_nan() || result.is_infinite() {
            return CalcResult::Error {
                error: Error::NUM,
                origin: cell,
                message: "Invalid parameter for Gamma Ln function".to_string(),
            };
        }
        CalcResult::Number(result)
    }

    pub(crate) fn fn_gamma_ln_precise(
        &mut self,
        args: &[Node],
        cell: CellReferenceIndex,
    ) -> CalcResult {
        self.fn_gamma_ln(args, cell)
    }
}

/// The largest shape [`gamma_inverse`] solves for (CHISQ.INV: degrees of freedom up to 2E6).
const GAMMA_INVERSE_MAX_SHAPE: f64 = 1e6;

/// EGRET PATCH (gamma-inv-relative): the x >= 0 with P(shape, x) = `p` (or Q(shape, x) = `p` when
/// `upper`), scale 1. statrs' `Gamma::inverse_cdf` stops on an absolute step, so it cannot go below about
/// 9.3e-10 and loses digits elsewhere (CHISQ.INV(1E-20,2) gave 9.3e-10, not 2e-20). This brackets the
/// root within a factor of two and bisects to a relative width of a few ulps, always on the smaller
/// of P and Q. None (shown as #NUM!) when the root is out of range or the result
/// does not reproduce `p` to 1e-6, rather than an inaccurate number.
pub(crate) fn gamma_inverse(shape: f64, p: f64, upper: bool) -> Option<f64> {
    if !(shape > 0.0) || !(0.0..=1.0).contains(&p) {
        return None;
    }
    // Solve on the smaller tail: 1 - p is exact for p >= 0.5, and the small tail keeps its digits
    // (CHISQ.INV.RT(0.9999999999,3) is the lower tail at 1.0000000827e-10).
    let (p, upper) = if p > 0.5 { (1.0 - p, !upper) } else { (p, upper) };
    // Increasing in x: the upper tail is negated.
    let f = |x: f64| -> f64 {
        if upper {
            -gamma_ur(shape, x)
        } else {
            gamma_lr(shape, x)
        }
    };
    let t = if upper { -p } else { p };
    let (at_zero, at_inf) = if upper { (1.0, 0.0) } else { (0.0, 1.0) };
    if p == at_zero {
        return Some(0.0);
    }
    if p == at_inf {
        return None;
    }
    // EGRET PATCH (gamma-inv-relative): statrs' incomplete gamma costs about sqrt(shape) steps
    // near the root (a shape of 1E308 never finished), so past the two ends above a shape over
    // 1E6 (CHISQ.INV degrees of freedom over 2E6) is #NUM!.
    if shape > GAMMA_INVERSE_MAX_SHAPE {
        return None;
    }
    let mut lo = shape.max(1.0);
    let mut hi = lo;
    if f(lo) < t {
        while f(hi) < t {
            lo = hi;
            hi *= 2.0;
            if hi > 1e300 {
                return None;
            }
        }
    } else {
        while f(lo) >= t {
            hi = lo;
            lo *= 0.5;
            if lo < 1e-300 {
                return None;
            }
        }
    }
    // f(lo) < t <= f(hi) and hi <= 2 lo.
    for _ in 0..200 {
        if hi - lo <= 4.0 * f64::EPSILON * lo {
            break;
        }
        let mid = lo + (hi - lo) / 2.0;
        if f(mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let x = lo + (hi - lo) / 2.0;
    let got = f(x);
    if !got.is_finite() || ((got - t) / t).abs() > 1e-6 {
        return None;
    }
    Some(x)
}
