use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{de, Deserializer, Serializer};

pub fn serialize<S>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let normalized = value.normalize();
    if normalized.fract().is_zero() {
        if let Ok(i) = i64::try_from(normalized.mantissa() / 10i128.pow(normalized.scale())) {
            return serializer.serialize_i64(i);
        }
    }
    let n = value
        .to_string()
        .parse::<f64>()
        .map_err(serde::ser::Error::custom)?;
    serializer.serialize_f64(n)
}

pub fn deserialize<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    struct DecimalVisitor;

    impl<'de> de::Visitor<'de> for DecimalVisitor {
        type Value = Decimal;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a decimal number or string")
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Decimal::from(v))
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Decimal::from(v))
        }

        fn visit_i128<E>(self, v: i128) -> Result<Self::Value, E> {
            Ok(Decimal::from(v))
        }

        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if !v.is_finite() {
                return Err(E::custom("non-finite float cannot be converted to Decimal"));
            }
            Decimal::from_str(&v.to_string())
                .or_else(|_| {
                    Decimal::from_f64_retain(v)
                        .ok_or_else(|| "float out of Decimal range".to_string())
                })
                .map_err(E::custom)
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Decimal::from_str(v.trim()).map_err(E::custom)
        }
    }

    deserializer.deserialize_any(DecimalVisitor)
}
