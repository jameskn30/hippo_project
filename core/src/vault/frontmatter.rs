use std::{iter::Peekable, sync::LazyLock};

use chrono::{FixedOffset, NaiveDate};
use granit_parser::{Event, Parser, ScalarStyle, Tag};
use num_bigint::BigInt;
use regex::Regex;
use serde_json::{Map, Number, Value};

const MAX_EVENTS: usize = 10_000;
const MAX_DEPTH: usize = 50;
const MAX_INTEGER_DIGITS: usize = 4_300;
const MAX_INTEGER_BITS: u64 = 14_285;
static INTEGER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[+-]?(?:0b[01_]+|0[0-7_]+|0|[1-9][0-9_]*|0x[0-9a-fA-F_]+|[1-9][0-9_]*(?::[0-5]?[0-9])+)$").unwrap()
});
static FLOAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[+-]?[0-9][0-9_]*\.[0-9_]*(?:[eE][+-][0-9]+)?|\.[0-9][0-9_]*(?:[eE][+-][0-9]+)?|[+-]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[+-]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$").unwrap()
});
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?x)(?P<year>[0-9]{4})-(?P<month>[0-9]{1,2})-(?P<day>[0-9]{1,2})
        (?:[Tt]|[\x20\t]+)(?P<hour>[0-9]{1,2}):(?P<minute>[0-9]{2}):(?P<second>[0-9]{2})
        (?:\.(?P<fraction>[0-9]*))?(?:[\x20\t]*(?:(?P<utc>Z)|(?P<sign>[+-])(?P<tz_hour>[0-9]{1,2})(?::(?P<tz_minute>[0-9]{2}))?))?$").unwrap()
});

/// Keep the prior YAML 1.1 scalar resolution and strict JSON mapping rules.
/// Stream events so oversized or aliased documents never become value trees.
pub(super) fn load(source: &str) -> Option<Map<String, Value>> {
    let mut events = Parser::new_from_str(source)
        .keep_tags(true)
        .take(MAX_EVENTS)
        .map(|event| event.ok().map(|(value, _)| value))
        .peekable();
    if !matches!(events.next()??, Event::StreamStart { .. }) {
        return None;
    }
    if matches!(events.peek(), Some(Some(Event::StreamEnd { .. }))) {
        return Some(Map::new());
    }
    if !matches!(events.next()??, Event::DocumentStart { .. }) {
        return None;
    }
    let Value::Object(value) = read_value(&mut events, 0)? else {
        return None;
    };
    if matches!(events.next()??, Event::DocumentEnd { .. })
        && matches!(events.next()??, Event::StreamEnd { .. })
    {
        Some(value)
    } else {
        None
    }
}

fn read_value<'a>(
    events: &mut Peekable<impl Iterator<Item = Option<Event<'a>>>>,
    depth: usize,
) -> Option<Value> {
    match events.next()?? {
        Event::Scalar {
            value, style, tag, ..
        } => scalar(&value, style, tag.as_deref()),
        Event::SequenceStart { tag, .. } if depth < MAX_DEPTH => {
            let mut values = Vec::new();
            while !matches!(events.peek()?, Some(Event::SequenceEnd { .. })) {
                values.push(read_value(events, depth + 1)?);
            }
            events.next();
            match tag.as_deref() {
                None => Some(Value::Array(values)),
                Some(tag) if tag.is_yaml_core_schema_tag("seq") => Some(Value::Array(values)),
                Some(tag)
                    if values.is_empty() && matches!(tag.core_suffix(), Some("omap" | "pairs")) =>
                {
                    Some(Value::Array(values))
                }
                _ => None,
            }
        }
        Event::MappingStart { tag, .. }
            if depth < MAX_DEPTH
                && tag
                    .as_deref()
                    .is_none_or(|tag| tag.is_yaml_core_schema_tag("map")) =>
        {
            let mut values = Map::new();
            let mut inherited = Map::new();
            while !matches!(events.peek()?, Some(Event::MappingEnd { .. })) {
                if let Some(Some(Event::Scalar {
                    value, style, tag, ..
                })) = events.peek()
                    && (tag
                        .as_deref()
                        .is_some_and(|tag| tag.is_yaml_core_schema_tag("merge"))
                        || (tag.is_none()
                            && matches!(style, ScalarStyle::Plain { .. })
                            && value == "<<"))
                {
                    events.next();
                    match read_value(events, depth + 1)? {
                        Value::Object(mapping) => inherited.extend(mapping),
                        Value::Array(mappings) => {
                            for mapping in mappings.into_iter().rev() {
                                let Value::Object(mapping) = mapping else {
                                    return None;
                                };
                                inherited.extend(mapping);
                            }
                        }
                        _ => return None,
                    }
                } else {
                    let Event::Scalar {
                        value: key,
                        style,
                        tag,
                        ..
                    } = events.next()??
                    else {
                        return None;
                    };
                    if scalar_kind(&key, style, tag.as_deref())? != "str" {
                        return None;
                    }
                    values.insert(key.into_owned(), read_value(events, depth + 1)?);
                }
            }
            events.next();
            // Explicit keys override merged defaults.
            inherited.extend(values);
            Some(Value::Object(inherited))
        }
        _ => None,
    }
}

fn scalar_kind<'a>(value: &str, style: ScalarStyle, tag: Option<&'a Tag>) -> Option<&'a str> {
    Some(match tag {
        Some(tag) => tag.core_suffix()?,
        None if !matches!(style, ScalarStyle::Plain { .. }) => "str",
        None if matches!(value, "~" | "" | "null" | "Null" | "NULL") => "null",
        None if boolean(value).is_some() => "bool",
        None if INTEGER.is_match(value) => "int",
        None if FLOAT.is_match(value) => "float",
        None if TIMESTAMP.is_match(value) || date_shape(value) => "timestamp",
        None => "str",
    })
}

fn scalar(value: &str, style: ScalarStyle, tag: Option<&Tag>) -> Option<Value> {
    match scalar_kind(value, style, tag)? {
        "str" => Some(Value::String(value.to_owned())),
        "null" => Some(Value::Null),
        "bool" => boolean(&value.to_ascii_lowercase()).map(Value::Bool),
        "int" => integer(value).map(Value::Number),
        "float" => float(value).map(Value::Number),
        "timestamp" => timestamp(value).map(Value::String),
        _ => None,
    }
}

fn boolean(value: &str) -> Option<bool> {
    match value {
        "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => Some(true),
        "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => Some(false),
        _ => None,
    }
}

fn integer(value: &str) -> Option<Number> {
    let unsigned = value.trim_start_matches(['+', '-']).replace('_', "");
    if unsigned.len() > MAX_INTEGER_BITS as usize {
        return None;
    }
    let base_and_digits = if let Some(digits) = unsigned.strip_prefix("0x") {
        Some((16, digits))
    } else if let Some(digits) = unsigned.strip_prefix("0b") {
        Some((2, digits))
    } else if unsigned.starts_with('0') && unsigned.len() > 1 {
        Some((8, unsigned.as_str()))
    } else {
        None
    };
    let mut number = if let Some((base, digits)) = base_and_digits {
        BigInt::parse_bytes(digits.as_bytes(), base)?
    } else {
        let mut number = BigInt::from(0);
        for field in unsigned.split(':') {
            number = number * 60u32 + BigInt::parse_bytes(field.as_bytes(), 10)?;
            if number.bits() > MAX_INTEGER_BITS {
                return None;
            }
        }
        number
    };
    if value.starts_with('-') {
        number = -number;
    }
    if number.bits() > MAX_INTEGER_BITS {
        return None;
    }
    let decimal = number.to_string();
    (decimal.trim_start_matches('-').len() <= MAX_INTEGER_DIGITS).then(|| decimal.parse().ok())?
}

fn float(value: &str) -> Option<Number> {
    let unsigned = value.trim_start_matches(['+', '-']).replace('_', "");
    let mut number = 0.0;
    for field in unsigned.split(':') {
        number = number * 60.0 + field.parse::<f64>().ok()?;
    }
    if value.starts_with('-') {
        number = -number;
    }
    Number::from_f64(number)
}

fn date_shape(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

fn timestamp(value: &str) -> Option<String> {
    if date_shape(value) {
        let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
        return (!value.starts_with("0000")).then(|| date.to_string());
    }
    let fields = TIMESTAMP.captures(value)?;
    let year = fields["year"].parse().ok()?;
    if year == 0 {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        year,
        fields["month"].parse().ok()?,
        fields["day"].parse().ok()?,
    )?;
    let micros = fields
        .name("fraction")
        .map(|part| {
            let fraction = part.as_str();
            format!("{:0<6}", &fraction[..fraction.len().min(6)]).parse::<u32>()
        })
        .transpose()
        .ok()?
        .unwrap_or(0);
    let time = date.and_hms_micro_opt(
        fields["hour"].parse().ok()?,
        fields["minute"].parse().ok()?,
        fields["second"].parse().ok()?,
        micros,
    )?;
    let mut output = time.format("%Y-%m-%dT%H:%M:%S").to_string();
    if micros != 0 {
        output.push_str(&format!(".{micros:06}"));
    }
    if fields.name("utc").is_some() {
        output.push_str("+00:00");
    } else if let Some(sign) = fields.name("sign") {
        let hours = fields["tz_hour"].parse::<i32>().ok()?;
        let mins = fields
            .name("tz_minute")
            .map_or("0", |value| value.as_str())
            .parse::<i32>()
            .ok()?;
        let seconds = (hours * 60 + mins) * 60;
        let offset = if sign.as_str() == "-" {
            FixedOffset::west_opt(seconds)?
        } else {
            FixedOffset::east_opt(seconds)?
        };
        output.push_str(&offset.to_string());
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::load;

    #[test]
    fn date_keys_must_be_yaml_strings() {
        assert!(load("2026-12-10: meeting").is_none());
        assert!(load("!!timestamp '2026-12-10': meeting").is_none());
        assert_eq!(
            load("'2026-12-10': meeting").unwrap()["2026-12-10"],
            "meeting"
        );
        assert_eq!(load("date: 2026-12-10").unwrap()["date"], "2026-12-10");
    }
}
