//! `tokfold bench --base-price`: the bill and the saving in money, at a price the caller
//! names.
//!
//! The report prices the bill in *base-input units*: one unit is what one uncached input
//! token costs, and the other kinds of token cost the multipliers of [`super::MULTIPLIERS`]
//! times that. `--base-price PRICE` names what **one million** base-input units cost, which
//! is the input price per million tokens of a price list, in whatever currency the caller
//! has in mind. Every amount is then `units × PRICE / 1 000 000`. This build holds no price
//! table and names no currency: an amount is printed as a bare number.
//!
//! # What is priced
//!
//! The bill and the three figures the shares divide by it: what the tool results cost,
//! what the named profile would save on all tools, and what it would save on the results
//! the hook reaches. A result's cost needs the bill's write multiplier; without
//! one, the three result amounts are `n/a` (`null` in JSON), and the bill is still priced.
//! An amount too large to be a finite number is `n/a` too. The sidechain section and the
//! profile table are not priced.
//!
//! # What an amount is not
//!
//! It is a model, and the text report says so under the amounts. The bill is the usage the
//! transcripts record, priced at fixed list-price ratios: a price list whose ratios differ
//! (another model, a long-context rate, a batch discount) is priced wrong by them, and no
//! tax, credit, minimum or charge a transcript does not record is in it, nor a subagent's
//! requests. The result amounts inherit the mix of units the shares have: tool results are
//! counted with `--tokenizer`, the bill in the tokens Claude reported.
//!
//! # The price
//!
//! A decimal number above zero, as Rust's `f64` parser reads it: `3`, `0.25` and `1.5e1`
//! are prices. `NaN`, an infinity (`inf`, or `1e400`, which reads as one), zero (`0`,
//! `-0`, or `1e-400`, which reads as zero), a negative number and anything else are refused
//! before any file is read.

use std::fmt::{self, Write as _};

use tokfold_mcp::json::{Object, Value};

use super::{Bill, MULTIPLIERS, ProfileArg, Row, opt_float};

/// The base-input units one `--base-price` buys.
pub const UNITS_PER_PRICE: f64 = 1_000_000.0;

/// The parser of `--base-price`.
pub fn base_price_arg(text: &str) -> Result<f64, String> {
    let price: f64 = text
        .parse()
        .map_err(|_| format!("{text:?} is not a number; give the price of one million base-input units, such as 3 or 0.25"))?;
    if price.is_nan() {
        return Err(format!("{text:?} is not a number"));
    }
    if price.is_infinite() {
        return Err(format!("{text:?} is not finite"));
    }
    if price <= 0.0 {
        return Err(format!("{text:?} is not above zero"));
    }
    Ok(price)
}

/// The four amounts, in the caller's money; `None` where the share has no figure to
/// price or the amount is not finite.
#[derive(Debug, Clone, Copy)]
pub(super) struct Amounts {
    price: f64,
    bill: Option<f64>,
    tool_results: Option<f64>,
    saving: Option<f64>,
    hook_saving: Option<f64>,
}

impl Amounts {
    pub(super) fn new(
        price: f64,
        bill: &Bill,
        total: &Row,
        hooked: &Row,
        named: ProfileArg,
    ) -> Self {
        let m = &MULTIPLIERS;
        // The price of one unit first: `units × price` can overflow where the amount does not.
        let per_unit = price / UNITS_PER_PRICE;
        let money = |units: f64| Some(units * per_unit).filter(|x| x.is_finite());
        let at_write =
            |cost: &dyn Fn(f64) -> f64| bill.write_multiplier.and_then(|w| money(cost(w)));
        let saving = |row: &Row| {
            let after = &row.profiles.get(named).after;
            at_write(&|w| row.before.cost(w, m) - after.cost(w, m))
        };
        Self {
            price,
            bill: money(bill.units),
            tool_results: at_write(&|w| total.before.cost(w, m)),
            saving: saving(total),
            hook_saving: saving(hooked),
        }
    }

    /// The `money` object of the JSON report's `bill`.
    pub(super) fn json(&self) -> Value {
        Object::new()
            .set("basePrice", Value::Float(self.price))
            .set("unitsPerBasePrice", Value::Float(UNITS_PER_PRICE))
            .set("bill", opt_float(self.bill))
            .set("toolResults", opt_float(self.tool_results))
            .set("saving", opt_float(self.saving))
            .set("hookMatchedSaving", opt_float(self.hook_saving))
            .build()
    }

    /// The lines of the text report's bill section, after the shares; `tokenizer` is what
    /// the results are counted with and `width` the width of the labels.
    pub(super) fn text(&self, out: &mut String, tokenizer: &str, width: usize) -> fmt::Result {
        writeln!(
            out,
            "in money, at --base-price {} per 1000000 base-input units (one unit = one uncached \
             input token), in the currency of that price:",
            self.price
        )?;
        let amount = |x: Option<f64>| x.map_or_else(|| "n/a".to_owned(), |x| format!("{x:.4}"));
        for (label, value) in [
            ("bill:", self.bill),
            ("tool results:", self.tool_results),
            ("saving, all tools:", self.saving),
            ("saving, mcp__.* (hook matcher):", self.hook_saving),
        ] {
            writeln!(out, "{label:<width$}{}", amount(value))?;
        }
        writeln!(
            out,
            "a model, not an invoice: the usage the transcripts record at the fixed multipliers \
             above, times\n  --base-price. A price list with other ratios (another model, a \
             long-context or batch rate) is\n  priced wrong by them; no tax, discount, credit or \
             charge the transcripts do not record is in it,\n  nor a subagent's requests; and \
             the results and savings are counted in {tokenizer} tokens, priced\n  as if they \
             were Claude's."
        )
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::base_price_arg;

    #[test]
    fn a_price_is_a_finite_number_above_zero() {
        for (text, price) in [("3", 3.0), ("0.25", 0.25), ("1.5e1", 15.0), ("+2", 2.0)] {
            assert!(
                (base_price_arg(text).unwrap() - price).abs() < f64::EPSILON,
                "{text}"
            );
        }
        for (text, says) in [
            ("NaN", "is not a number"),
            ("nan", "is not a number"),
            ("inf", "is not finite"),
            ("-infinity", "is not finite"),
            ("1e400", "is not finite"),
            ("0", "is not above zero"),
            ("-0", "is not above zero"),
            ("0.0", "is not above zero"),
            ("1e-400", "is not above zero"),
            ("-3", "is not above zero"),
            ("", "is not a number"),
            ("3,50", "is not a number"),
            ("$3", "is not a number"),
            (" 3", "is not a number"),
        ] {
            let err = base_price_arg(text).unwrap_err();
            assert!(err.contains(says), "{text:?}: {err}");
        }
    }
}
