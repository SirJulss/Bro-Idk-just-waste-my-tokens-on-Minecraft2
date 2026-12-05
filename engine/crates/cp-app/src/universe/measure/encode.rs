//! Schema 3 includes measurements near 10⁻⁹. Preserve the measured binary64 value
//! across recording and subsequent evaluation, including values either side of a gate.
use crate::json::Json;
use std::fmt::Write as _;

pub(super) fn report(value: &Json) -> String {
    let mut out = String::new();
    item(value, &mut out, 0);
    out.push('\n');
    out
}

fn item(value: &Json, out: &mut String, depth: usize) {
    let (begin, end, len) = match value {
        Json::Array(values) => ('[', ']', values.len()),
        Json::Object(entries) => ('{', '}', entries.len()),
        Json::Number(v) if v.is_finite() => {
            let _ = write!(out, "{v}");
            return;
        }
        scalar => {
            out.push_str(scalar.render().trim_end());
            return;
        }
    };
    out.push(begin);
    for i in 0..len {
        out.push_str(if i == 0 { "\n" } else { ",\n" });
        out.extend(std::iter::repeat_n(' ', 2 * (depth + 1)));
        let child = match value {
            Json::Object(entries) => {
                let (key, child) = &entries[i];
                out.push_str(Json::from(key.as_str()).render().trim_end());
                out.push_str(": ");
                child
            }
            Json::Array(values) => &values[i],
            _ => unreachable!(),
        };
        item(child, out, depth + 1);
    }
    if len != 0 {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', 2 * depth));
    }
    out.push(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radiance_on_either_side_of_gate_survives_disk_roundtrip() {
        let values = Json::Array(vec![9.9999e-9.into(), 1.00001e-8.into()]);
        let value = Json::object().with("aperture \"Y\"", values);
        assert_eq!(Json::parse(&report(&value)).unwrap(), value);
    }
}
