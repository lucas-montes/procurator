//! What machines and VMs cost a month (plan T27, D8). Platform config gives
//! each machine a monthly price, or a purchase price over a lifetime plus
//! fixed monthly extras, and one electricity price per kWh. A machine's
//! month is that fixed part plus its average measured power (T25) over a
//! month at that price. Each VM gets a share of it: half for its vCPUs and
//! half for its memory, against the machine's registered capacity, so a
//! fully reserved machine's VMs add up to the machine.

use serde::Deserialize;

/// Hours in an average month (365.25 × 24 / 12, rounded).
const HOURS_PER_MONTH: f64 = 730.0;

/// The `[cost]` section.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostConfig {
    /// Shown next to every amount, e.g. `EUR`.
    currency: String,
    /// Per kWh, in `currency`.
    electricity_per_kwh: f64,
    #[serde(default)]
    machines: Vec<MachinePrice>,
}

/// One machine's price.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MachinePrice {
    id: String,
    /// Rented: what a month costs.
    #[serde(default)]
    monthly: Option<f64>,
    /// Owned: what it cost, spread over `lifetime_months`.
    #[serde(default)]
    purchase: Option<f64>,
    #[serde(default)]
    lifetime_months: Option<u32>,
    /// Owned or rented: rack space, uplink, support.
    #[serde(default)]
    extras_monthly: Option<f64>,
}

/// A `[cost]` section that cannot price what it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CostError {
    /// A machine with neither `monthly` nor `purchase` and `lifetime_months`,
    /// or with both.
    Price(String),
    /// A negative price, or a zero lifetime.
    Negative(String),
}

impl std::fmt::Display for CostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Price(id) => write!(
                f,
                "machine {id} needs either `monthly`, or `purchase` with `lifetime_months`"
            ),
            Self::Negative(id) => write!(f, "machine {id} has a negative price or a zero lifetime"),
        }
    }
}

impl std::error::Error for CostError {}

impl CostConfig {
    /// Refuses machines it cannot price.
    ///
    /// # Errors
    ///
    /// The first machine refused.
    pub fn check(&self) -> Result<(), CostError> {
        for machine in &self.machines {
            let id = || machine.id.clone();
            match (machine.monthly, machine.purchase, machine.lifetime_months) {
                (Some(monthly), None, None) if monthly >= 0.0 => {}
                (None, Some(purchase), Some(months)) if purchase >= 0.0 && months > 0 => {}
                (Some(_), None, None) | (None, Some(_), Some(_)) => {
                    return Err(CostError::Negative(id()));
                }
                _ => return Err(CostError::Price(id())),
            }
            if machine.extras_monthly.is_some_and(|extras| extras < 0.0) {
                return Err(CostError::Negative(id()));
            }
        }
        if self.electricity_per_kwh < 0.0 {
            return Err(CostError::Negative(String::from("(electricity)")));
        }
        Ok(())
    }

    /// Machine `id`'s month with `watts` average power; none when the config
    /// does not price it.
    #[must_use]
    pub fn machine(&self, id: &str, watts: Option<f32>) -> Option<MachineCost<'_>> {
        let price = self.machines.iter().find(|machine| machine.id == id)?;
        let base = match (price.monthly, price.purchase, price.lifetime_months) {
            (Some(monthly), _, _) => monthly,
            (None, Some(purchase), Some(months)) => purchase / f64::from(months),
            _ => return None,
        };
        let fixed = base + price.extras_monthly.unwrap_or(0.0);
        let power = watts.map_or(0.0, |watts| {
            f64::from(watts) / 1000.0 * HOURS_PER_MONTH * self.electricity_per_kwh
        });
        Some(MachineCost {
            fixed,
            power,
            watts,
            currency: &self.currency,
        })
    }
}

/// A machine's month.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MachineCost<'c> {
    fixed: f64,
    /// Average power over a month at the electricity price; 0 when unknown.
    power: f64,
    watts: Option<f32>,
    currency: &'c str,
}

impl MachineCost<'_> {
    /// Writes the whole machine's month, or `share` of it for a VM.
    pub fn write(&self, share: f64, mut out: commands::master_capnp::cost_node::Builder<'_>) {
        out.set_monthly((self.fixed + self.power) * share);
        out.set_fixed(self.fixed * share);
        out.set_power(self.power * share);
        out.set_watts(self.watts.unwrap_or(-1.0));
        out.set_share(share);
        out.set_currency(self.currency);
    }
}

/// A VM's share of its machine: half vCPUs, half memory, against the
/// machine's capacity; none without one.
#[must_use]
pub fn share((cpus, memory_mib): (u32, u64), capacity: (u32, u64)) -> Option<f64> {
    if capacity.0 == 0 || capacity.1 == 0 {
        return None;
    }
    // Why the casts: sizes far below 2^53.
    #[allow(clippy::cast_precision_loss)]
    let memory = memory_mib as f64 / capacity.1 as f64;
    Some(0.5 * f64::from(cpus) / f64::from(capacity.0) + 0.5 * memory)
}

/// A running average of a worker's power samples.
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerAverage {
    sum: f64,
    count: u64,
}

impl PowerAverage {
    /// Adds one sample; unknown ones do not count.
    pub fn add(&mut self, watts: Option<f32>) {
        if let Some(watts) = watts {
            self.sum += f64::from(watts);
            self.count += 1;
        }
    }

    /// The mean so far; none before a known sample.
    #[must_use]
    pub fn mean(&self) -> Option<f32> {
        // Why the casts: a mean of watts, for display and pricing.
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        (self.count > 0).then(|| (self.sum / self.count as f64) as f32)
    }
}
