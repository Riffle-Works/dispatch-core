//! What a project's `.dispatch/config.yml` says about planning, under its
//! `planning:` key: capacity per person, watchers, the estimate scale, the
//! daily allocation, milestone weights and the thresholds. Every key is
//! optional; a project without the block plans with the defaults.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Thresholds, in days, and which project statuses count as active.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Tuning {
    /// Warn this many days before a milestone is due.
    pub warn_lead_days: i64,
    /// No change among a milestone's tasks for this long reads as stalled.
    pub stall_days: i64,
    /// The time-left denominator of the behind-pace check; 0 turns it off.
    pub pace_window_days: i64,
    /// How long a task the allocation gave someone reads as new to them.
    pub new_badge_days: i64,
    pub timeline_days_back: i64,
    pub timeline_days_ahead: i64,
    /// Status types (`unstarted`, `started`, …) of an active project. Only
    /// active projects are allocated and warned about.
    pub active_project_statuses: Vec<String>,
}

/// The most days any threshold may be: ten years.
pub const MAX_DAYS: i64 = 3650;

impl Tuning {
    /// Refuse a threshold below 0 or above [`MAX_DAYS`], naming it.
    pub fn check(&self) -> Result<(), String> {
        for (name, days) in [
            ("warnLeadDays", self.warn_lead_days),
            ("stallDays", self.stall_days),
            ("paceWindowDays", self.pace_window_days),
            ("newBadgeDays", self.new_badge_days),
            ("timelineDaysBack", self.timeline_days_back),
            ("timelineDaysAhead", self.timeline_days_ahead),
        ] {
            if !(0..=MAX_DAYS).contains(&days) {
                return Err(format!(
                    "`planning.{name}` must be 0 to {MAX_DAYS} days; got {days}"
                ));
            }
        }
        Ok(())
    }
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            warn_lead_days: 7,
            stall_days: 7,
            pace_window_days: 7,
            new_badge_days: 7,
            timeline_days_back: 14,
            timeline_days_ahead: 70,
            active_project_statuses: vec!["unstarted".into(), "started".into()],
        }
    }
}

/// Linear's estimate scales. T-shirt sizes are stored as the numbers they
/// stand for (XS 1 … XL 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Scale {
    NotUsed,
    Exponential,
    #[default]
    Fibonacci,
    Linear,
    TShirt,
}

/// Whether the core applies the allocation once a day on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AllocationMode {
    #[default]
    Manual,
    Daily,
}

/// One estimate a task may take on the project's scale.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct EstimateOption {
    pub value: f64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Points a person can take on in a week, by assignee (`human:wyat`).
    pub capacity: BTreeMap<String, f64>,
    /// Capacity of anyone `capacity` does not name; none when left out.
    pub default_capacity: Option<f64>,
    /// People told about every notice, besides each project's lead.
    pub watchers: Vec<String>,
    pub estimates: Scale,
    /// Allow an estimate of 0.
    pub estimates_allow_zero: bool,
    /// Offer the scale's extended values (13 and 21 on Fibonacci).
    pub estimates_extended: bool,
    pub allocation: AllocationMode,
    /// Milestone order overrides by milestone id: higher comes first.
    pub weights: BTreeMap<String, f64>,
    #[serde(flatten)]
    pub tuning: Tuning,
}

impl Settings {
    /// The settings `config` (the whole parsed config file) declares.
    pub fn from_config(config: &Value) -> Result<Settings, String> {
        match config.get("planning") {
            None | Some(Value::Null) => Ok(Settings::default()),
            Some(block) => {
                let settings: Settings = serde_json::from_value(block.clone())
                    .map_err(|e| format!("`planning`: {e}"))?;
                settings.tuning.check()?;
                Ok(settings)
            }
        }
    }

    /// A person's weekly capacity in points, if anyone set one.
    pub fn capacity_of(&self, person: &str) -> Option<f64> {
        self.capacity.get(person).copied().or(self.default_capacity)
    }

    /// The estimates the scale offers, smallest first; empty when not used.
    pub fn estimate_options(&self) -> Vec<EstimateOption> {
        let (base, extended): (&[f64], &[f64]) = match self.estimates {
            Scale::NotUsed => return Vec::new(),
            Scale::Exponential => (&[1.0, 2.0, 4.0, 8.0, 16.0], &[32.0, 64.0]),
            Scale::Fibonacci | Scale::TShirt => (&[1.0, 2.0, 3.0, 5.0, 8.0], &[13.0, 21.0]),
            Scale::Linear => (&[1.0, 2.0, 3.0, 4.0, 5.0], &[6.0, 7.0]),
        };
        let zero: &[f64] = if self.estimates_allow_zero {
            &[0.0]
        } else {
            &[]
        };
        let more: &[f64] = if self.estimates_extended {
            extended
        } else {
            &[]
        };
        zero.iter()
            .chain(base)
            .chain(more)
            .map(|&value| EstimateOption {
                value,
                label: self.estimate_label(value),
            })
            .collect()
    }

    /// How an estimate reads on the scale: "5", or "L" in T-shirt sizes.
    pub fn estimate_label(&self, value: f64) -> String {
        const SHIRTS: [(f64, &str); 7] = [
            (1.0, "XS"),
            (2.0, "S"),
            (3.0, "M"),
            (5.0, "L"),
            (8.0, "XL"),
            (13.0, "XXL"),
            (21.0, "XXXL"),
        ];
        if self.estimates == Scale::TShirt
            && let Some((_, name)) = SHIRTS
                .iter()
                .find(|(v, _)| (*v - value).abs() < f64::EPSILON)
        {
            return (*name).to_owned();
        }
        value.to_string()
    }

    /// Whether missing estimates are worth a warning.
    pub fn uses_estimates(&self) -> bool {
        self.estimates != Scale::NotUsed
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_config_without_a_planning_block_plans_with_the_defaults() {
        let s = Settings::from_config(&json!({ "statuses": [] })).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.tuning.warn_lead_days, 7);
        assert_eq!(s.capacity_of("human:a"), None);
    }

    #[test]
    fn capacity_falls_back_to_the_default_and_thresholds_merge() {
        let s = Settings::from_config(&json!({ "planning": {
            "capacity": { "human:a": 10 },
            "defaultCapacity": 6,
            "stallDays": 3,
            "allocation": "daily",
        }}))
        .unwrap();
        assert_eq!(s.capacity_of("human:a"), Some(10.0));
        assert_eq!(s.capacity_of("human:b"), Some(6.0));
        assert_eq!(s.tuning.stall_days, 3);
        assert_eq!(
            s.tuning.warn_lead_days, 7,
            "unnamed thresholds keep defaults"
        );
        assert_eq!(s.allocation, AllocationMode::Daily);
    }

    #[test]
    fn a_bad_block_says_which_key() {
        let err =
            Settings::from_config(&json!({ "planning": { "estimates": "huge" } })).unwrap_err();
        assert!(err.contains("planning"), "{err}");
    }

    #[test]
    fn out_of_range_thresholds_are_refused_by_name() {
        for (key, bad) in [
            ("stallDays", json!(-1)),
            ("timelineDaysAhead", json!(i64::MAX)),
            ("warnLeadDays", json!(3651)),
        ] {
            let err = Settings::from_config(&json!({ "planning": { key: bad } })).unwrap_err();
            assert!(err.contains(key), "{err}");
        }
        assert!(
            Settings::from_config(&json!({ "planning": { "paceWindowDays": 0 } })).is_ok(),
            "0 turns the pace check off"
        );
    }

    #[test]
    fn estimate_options_follow_the_scale() {
        let mut s = Settings {
            estimates: Scale::TShirt,
            estimates_extended: true,
            ..Settings::default()
        };
        let labels: Vec<String> = s.estimate_options().into_iter().map(|o| o.label).collect();
        assert_eq!(labels, ["XS", "S", "M", "L", "XL", "XXL", "XXXL"]);
        s.estimates = Scale::Linear;
        s.estimates_extended = false;
        s.estimates_allow_zero = true;
        let values: Vec<f64> = s.estimate_options().into_iter().map(|o| o.value).collect();
        assert_eq!(values, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        s.estimates = Scale::NotUsed;
        assert!(s.estimate_options().is_empty(), "no options when not used");
        assert!(!s.uses_estimates());
    }
}
