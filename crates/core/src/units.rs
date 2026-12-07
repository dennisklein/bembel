//! The unit table of the grammar. A `quantity` field names one unit; a value
//! may use any unit of the same dimension.

/// (unit, dimension, factor to the base unit of the dimension).
const UNITS: &[(&str, &str, f64)] = &[
    ("W", "power", 1.0),
    ("kW", "power", 1e3),
    ("MW", "power", 1e6),
    ("VA", "apparent-power", 1.0),
    ("kVA", "apparent-power", 1e3),
    ("Wh", "energy", 1.0),
    ("kWh", "energy", 1e3),
    ("MWh", "energy", 1e6),
    ("V", "voltage", 1.0),
    ("kV", "voltage", 1e3),
    ("A", "current", 1.0),
    ("mA", "current", 1e-3),
    ("mm", "length", 1e-3),
    ("cm", "length", 1e-2),
    ("m", "length", 1.0),
    ("km", "length", 1e3),
    ("g", "mass", 1e-3),
    ("kg", "mass", 1.0),
    ("t", "mass", 1e3),
    ("B", "data", 1.0),
    ("kB", "data", 1e3),
    ("MB", "data", 1e6),
    ("GB", "data", 1e9),
    ("TB", "data", 1e12),
    ("PB", "data", 1e15),
    ("KiB", "data", 1024.0),
    ("MiB", "data", 1_048_576.0),
    ("GiB", "data", 1_073_741_824.0),
    ("TiB", "data", 1_099_511_627_776.0),
    ("PiB", "data", 1_125_899_906_842_624.0),
    ("bit/s", "data-rate", 1.0),
    ("kbit/s", "data-rate", 1e3),
    ("Mbit/s", "data-rate", 1e6),
    ("Gbit/s", "data-rate", 1e9),
    ("Hz", "frequency", 1.0),
    ("kHz", "frequency", 1e3),
    ("MHz", "frequency", 1e6),
    ("GHz", "frequency", 1e9),
    ("s", "time", 1.0),
    ("min", "time", 60.0),
    ("h", "time", 3600.0),
    ("d", "time", 86_400.0),
    ("degC", "temperature", 1.0),
    ("U", "rack-units", 1.0),
    ("%", "ratio", 1.0),
    ("BTU/h", "heat", 1.0),
    ("m3/h", "air-flow", 1.0),
];

fn entry(unit: &str) -> Option<&'static (&'static str, &'static str, f64)> {
    UNITS.iter().find(|(name, _, _)| *name == unit)
}

/// The dimension of a unit, or `None` for an unknown unit.
pub fn dimension(unit: &str) -> Option<&'static str> {
    entry(unit).map(|(_, dimension, _)| *dimension)
}

/// True when both units exist and measure the same dimension.
pub fn same_dimension(a: &str, b: &str) -> bool {
    matches!((dimension(a), dimension(b)), (Some(x), Some(y)) if x == y)
}

/// Converts a value between two units of one dimension.
pub fn convert(value: f64, from: &str, to: &str) -> Option<f64> {
    let (from, to) = (entry(from)?, entry(to)?);
    (from.1 == to.1).then(|| value * from.2 / to.2)
}

/// All unit names, for schemas and docs.
pub fn all() -> impl Iterator<Item = &'static str> {
    UNITS.iter().map(|(name, _, _)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_inside_a_dimension() {
        assert_eq!(convert(2.4, "kW", "W"), Some(2400.0));
        assert_eq!(convert(2048.0, "MiB", "GiB"), Some(2.0));
        assert_eq!(convert(1.0, "kW", "m"), None);
        assert_eq!(convert(1.0, "kW", "parsec"), None);
    }

    #[test]
    fn dimensions() {
        assert!(same_dimension("mm", "m"));
        assert!(!same_dimension("mm", "kg"));
        assert_eq!(dimension("degC"), Some("temperature"));
        assert_eq!(dimension("furlong"), None);
    }

    #[test]
    fn unit_names_are_unique() {
        let mut names: Vec<_> = all().collect();
        names.sort_unstable();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count);
    }
}
