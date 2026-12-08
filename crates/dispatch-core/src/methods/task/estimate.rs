//! Estimates on the project's scale (`planning.estimates` in
//! `.dispatch/config.yml`): exponential, fibonacci, linear or t-shirt, with
//! zero and the extended values allowed by config. T-shirt sizes are given
//! as `M` and stored as the points they stand for. A project whose config
//! names no scale takes any number, as before.

use home::model::Fields;
use kernel::rpc::RpcError;
use planning::settings::Settings;
use serde_json::Value;

/// Check `estimate` against `settings`' scale, turning a label (`L`, `5`)
/// into its points. `Ok(None)` for null, which every scale takes.
pub fn on_scale(estimate: &Value, settings: &Settings) -> Result<Option<f64>, String> {
    let options = settings.estimate_options();
    let allowed = || {
        if options.is_empty() {
            "the project does not use estimates".to_owned()
        } else {
            let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            format!("use one of: {}", labels.join(", "))
        }
    };
    let found = match estimate {
        Value::Null => return Ok(None),
        Value::Number(n) => n
            .as_f64()
            .and_then(|v| options.iter().find(|o| (o.value - v).abs() < f64::EPSILON)),
        Value::String(label) => options
            .iter()
            .find(|o| o.label.eq_ignore_ascii_case(label.trim())),
        _ => None,
    };
    found
        .map(|o| Some(o.value))
        .ok_or_else(|| format!("`estimate` {estimate} is not on the scale; {}", allowed()))
}

/// Check and normalise `fields`' estimate, when the config names a scale.
pub fn admit(fields: &mut Fields, config: &Value) -> Result<(), RpcError> {
    let Some(estimate) = fields.get("estimate") else {
        return Ok(());
    };
    let named = config
        .get("planning")
        .and_then(|p| p.get("estimates"))
        .is_some();
    if !named {
        return Ok(());
    }
    let settings = Settings::from_config(config).map_err(RpcError::invalid_params)?;
    let points = on_scale(estimate, &settings).map_err(RpcError::invalid_params)?;
    // `5` reads back as the integer 5, as it was given; `0.5` as a float.
    let value = points.map_or(Value::Null, |p| {
        serde_json::from_str(&p.to_string()).unwrap_or(Value::Null)
    });
    fields.insert("estimate".into(), value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn scale(planning: &Value) -> Settings {
        Settings::from_config(&json!({ "planning": planning })).unwrap()
    }

    #[test]
    fn each_scale_takes_its_values_and_refuses_others() {
        for (name, ok, bad) in [
            ("exponential", [1, 2, 4, 8, 16], [3, 5, 32]),
            ("fibonacci", [1, 2, 3, 5, 8], [4, 6, 13]),
            ("linear", [1, 2, 3, 4, 5], [6, 8, 0]),
            ("tShirt", [1, 2, 3, 5, 8], [4, 6, 0]),
        ] {
            let s = scale(&json!({ "estimates": name }));
            for v in ok {
                assert_eq!(
                    on_scale(&json!(v), &s),
                    Ok(Some(f64::from(v))),
                    "{name} {v}"
                );
            }
            for v in bad {
                let e = on_scale(&json!(v), &s).unwrap_err();
                assert!(e.contains("use one of"), "{name} {v}: {e}");
            }
        }
    }

    #[test]
    fn zero_and_extended_come_from_config_and_shirts_map_to_points() {
        let s = scale(
            &json!({ "estimates": "fibonacci", "estimatesAllowZero": true, "estimatesExtended": true }),
        );
        assert_eq!(on_scale(&json!(0), &s), Ok(Some(0.0)));
        assert_eq!(on_scale(&json!(21), &s), Ok(Some(21.0)));
        let shirts = scale(&json!({ "estimates": "tShirt" }));
        assert_eq!(on_scale(&json!("L"), &shirts), Ok(Some(5.0)));
        assert_eq!(on_scale(&json!("xs"), &shirts), Ok(Some(1.0)));
        assert!(
            on_scale(&json!("XXL"), &shirts)
                .unwrap_err()
                .contains("XS, S, M, L, XL")
        );
        let none = scale(&json!({ "estimates": "notUsed" }));
        assert!(
            on_scale(&json!(1), &none)
                .unwrap_err()
                .contains("does not use")
        );
        assert_eq!(on_scale(&Value::Null, &none), Ok(None));
    }

    #[test]
    fn a_config_without_a_scale_takes_any_number() {
        let mut fields = Fields::from([("estimate".to_owned(), json!(4))]);
        admit(&mut fields, &json!({})).unwrap();
        assert_eq!(fields["estimate"], 4);
        let config = json!({ "planning": { "estimates": "tShirt" } });
        let mut fields = Fields::from([("estimate".to_owned(), json!("M"))]);
        admit(&mut fields, &config).unwrap();
        assert_eq!(fields["estimate"], 3);
    }
}
