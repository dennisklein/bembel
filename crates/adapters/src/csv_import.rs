//! The DCIM CSV import. See `design/integrations#dcim-csv-import`.
//!
//! The helper reads one CSV file per kind and a map file. It gives a
//! command file and the problems of the rows that stay out of it.

use std::collections::{BTreeMap, BTreeSet, btree_map};

use bembel_core::id::{FieldPath, WordName};
use bembel_core::{SpaceName, Values};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command_file::{Allocation, CommandFile, Ends, FORMAT, Item, KeyRef, RowProblem};

/// The known files in the order of the import: name, required columns
/// and the columns that name a row for a lookup. Without such columns the
/// key column names the row.
pub const FILES: &[(&str, &[&str], &[&str])] = &[
    ("sites.csv", &["name"], &["name"]),
    ("rooms.csv", &["site", "name"], &["site", "name"]),
    (
        "racks.csv",
        &["site", "room", "name", "height"],
        &["site", "room", "name"],
    ),
    (
        "device-types.csv",
        &["vendor", "model", "height", "depth"],
        &["vendor", "model"],
    ),
    (
        "devices.csv",
        &[
            "site", "room", "rack", "name", "position", "face", "vendor", "model",
        ],
        &["site", "room", "name"],
    ),
    (
        "ports.csv",
        &["device", "name", "media", "speed"],
        &["device", "name"],
    ),
    (
        "cables.csv",
        &[
            "a_site", "a_room", "a_device", "a_port", "b_site", "b_room", "b_device", "b_port",
            "media", "length", "label",
        ],
        &[],
    ),
];

/// The columns whose values are integers unless the map says otherwise.
const INTEGER_COLUMNS: &[&str] = &["height", "depth", "position"];

/// The landscape key of the rows of a file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeySpec {
    /// The key name, for example `dcim-ref`.
    pub name: String,
    /// The column of the row id.
    pub column: String,
}

/// The type of the values of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    Text,
    Integer,
    Number,
    Boolean,
    /// A number with a unit: `2.5 m`, or `2.5` with the `unit` of the
    /// column.
    Quantity,
}

/// What a column gives.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnSpec {
    pub field: FieldPath,
    /// Values that set nothing. An empty value never sets a field.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Columns whose values name a row of another file. The field gets
    /// the record of that row.
    #[serde(default)]
    pub lookup: Vec<String>,
    /// The file of the lookup. Default: the file whose kind has the name
    /// of the field.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default, rename = "type")]
    pub value_type: Option<ValueType>,
    /// The unit of a `quantity` value without its own unit, for example
    /// `m`.
    #[serde(default)]
    pub unit: Option<String>,
    /// The pool of a position: `<ref field>#<pool>`. Default for a field
    /// `position`: `<kind>.rack#<face>`.
    #[serde(default)]
    pub allocate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum ColumnForm {
    Field(FieldPath),
    Spec(ColumnSpec),
}

impl From<ColumnForm> for ColumnSpec {
    fn from(form: ColumnForm) -> Self {
        match form {
            ColumnForm::Spec(spec) => spec,
            ColumnForm::Field(field) => ColumnSpec {
                field,
                ignore: Vec::new(),
                lookup: Vec::new(),
                from: None,
                value_type: None,
                unit: None,
                allocate: None,
            },
        }
    }
}

/// The map of one file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileMap {
    pub kind: WordName,
    pub key: KeySpec,
    #[serde(deserialize_with = "columns")]
    pub columns: Vec<(String, ColumnSpec)>,
    /// The first life-cycle state of new records.
    #[serde(default)]
    pub state: Option<String>,
    /// True for an edge kind: the fields `a` and `b` give the ends.
    #[serde(default)]
    pub edge: bool,
}

fn columns<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<(String, ColumnSpec)>, D::Error> {
    /// Keeps the columns in the order of the file.
    struct Columns;
    impl<'de> serde::de::Visitor<'de> for Columns {
        type Value = Vec<(String, ColumnSpec)>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map from column names to columns")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some((name, form)) = map.next_entry::<String, ColumnForm>()? {
                out.push((name, form.into()));
            }
            Ok(out)
        }
    }
    d.deserialize_map(Columns)
}

/// The map file: one map for each file name.
pub type MapFile = BTreeMap<String, FileMap>;

/// Reads a map file.
pub fn read_map(text: &str) -> Result<MapFile, String> {
    bembel_core::yaml::from_str(text).map_err(|e| format!("the map file: {e}"))
}

/// The result of an import: the command file and the problems of the
/// rows that stay out of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub file: CommandFile,
    pub problems: Vec<RowProblem>,
}

/// A column name in its compared form: lower case, without a part in
/// parentheses, with `_` for spaces and dashes.
pub fn column_name(header: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in header.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            c => out.push(c),
        }
    }
    out.trim()
        .to_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '-' { '_' } else { c })
        .collect()
}

fn known(file: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    FILES
        .iter()
        .find(|(name, ..)| *name == file)
        .map(|(_, required, names)| (*required, *names))
}

/// The file order: the files of the table first, then the others by name.
fn order(map: &MapFile) -> Vec<&str> {
    let mut out: Vec<&str> = FILES
        .iter()
        .map(|(name, ..)| *name)
        .filter(|name| map.contains_key(*name))
        .collect();
    out.extend(
        map.keys()
            .map(String::as_str)
            .filter(|n| known(n).is_none()),
    );
    out
}

/// The file of a lookup.
fn lookup_file<'a>(
    map: &'a MapFile,
    file: &str,
    spec: &ColumnSpec,
    before: &[&'a str],
) -> Result<&'a str, String> {
    if let Some(from) = &spec.from {
        return before
            .iter()
            .find(|f| **f == from.as_str())
            .copied()
            .ok_or_else(|| format!("{file}: the lookup file {from} is not an earlier file"));
    }
    let field = &spec.field.field;
    let found: Vec<&str> = before
        .iter()
        .copied()
        .filter(|f| {
            let local = map[*f].kind.alias();
            local == field || local.ends_with(&format!("-{field}"))
        })
        .collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(format!(
            "{file}: no earlier file holds the records of {}; give `from`",
            spec.field
        )),
        _ => Err(format!(
            "{file}: two earlier files can hold the records of {}; give `from`",
            spec.field
        )),
    }
}

fn typed(value: &str, value_type: ValueType, unit: Option<&str>) -> Result<Value, String> {
    match value_type {
        ValueType::Quantity => {
            let end = value
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(value.len());
            let (number, own) = (&value[..end], value[end..].trim());
            if number.parse::<f64>().is_err() {
                return Err(format!("{value:?} is not a number with a unit"));
            }
            match (own, unit) {
                ("", None) => Err(format!("{value:?} has no unit; give `unit` in the map")),
                ("", Some(unit)) => Ok(json!({"value": number, "unit": unit})),
                (own, _) => Ok(json!({"value": number, "unit": own})),
            }
        }
        ValueType::Text => Ok(Value::String(value.to_owned())),
        ValueType::Integer => value
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| format!("{value:?} is not an integer")),
        ValueType::Number => value
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| format!("{value:?} is not a number")),
        ValueType::Boolean => match value.to_lowercase().as_str() {
            "true" | "yes" | "1" => Ok(Value::Bool(true)),
            "false" | "no" | "0" => Ok(Value::Bool(false)),
            _ => Err(format!("{value:?} is not a boolean")),
        },
    }
}

/// The rows of a file with their line numbers, by compared column name.
/// A row that has the wrong number of cells or a cell that is not UTF-8
/// holds its problem.
struct Table {
    headers: Vec<String>,
    rows: Vec<(u64, Result<Vec<String>, String>)>,
}

impl Table {
    fn read(name: &str, bytes: &[u8]) -> Result<Self, String> {
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
        let headers: Vec<String> = reader
            .headers()
            .map_err(|e| format!("{name}: {e}"))?
            .iter()
            .map(|h| h.trim_start_matches('\u{feff}').to_owned())
            .collect();
        let mut rows = Vec::new();
        for record in reader.byte_records() {
            let record = record.map_err(|e| format!("{name}: {e}"))?;
            let line = record.position().map_or(0, |p| p.line());
            let row = if record.len() == headers.len() {
                record
                    .iter()
                    .zip(&headers)
                    .map(|(cell, header)| {
                        std::str::from_utf8(cell)
                            .map(|c| c.trim().to_owned())
                            .map_err(|_| format!("the cell of column {header} is not UTF-8"))
                    })
                    .collect()
            } else {
                Err(format!(
                    "the number of cells is {}, not {}",
                    record.len(),
                    headers.len()
                ))
            };
            rows.push((line, row));
        }
        Ok(Self { headers, rows })
    }

    fn column(&self, header: &str) -> Option<usize> {
        self.headers.iter().position(|h| h == header).or_else(|| {
            let wanted = column_name(header);
            self.headers.iter().position(|h| column_name(h) == wanted)
        })
    }
}

/// The compared form of a lookup value.
fn lookup_value(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.trim().to_lowercase()).collect()
}

/// The rows that a lookup value names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Named {
    /// The key value of the one row.
    One(String),
    /// More than one row: a lookup of the value fails.
    Many,
}

/// The lookup values of the rows of a file, with the key values.
type Index<'a> = BTreeMap<&'a str, BTreeMap<Vec<String>, Named>>;

/// The files that a lookup names. Only rows of these files need names
/// that no other row has.
fn lookup_targets<'a>(map: &'a MapFile, order: &[&'a str]) -> BTreeSet<&'a str> {
    let mut out = BTreeSet::new();
    for (place, name) in order.iter().enumerate() {
        for (_, spec) in &map[*name].columns {
            if !spec.lookup.is_empty()
                && let Ok(target) = lookup_file(map, name, spec, &order[..place])
            {
                out.insert(target);
            }
        }
    }
    out
}

/// `column=value` pairs for a message.
fn pairs(columns: &[String], values: &[&str]) -> String {
    columns
        .iter()
        .zip(values)
        .map(|(c, v)| format!("{c}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads the files with the map. `files` holds each file by its name. An
/// error stops the import; a row problem leaves the row out.
pub fn convert(
    map: &MapFile,
    files: &BTreeMap<String, Vec<u8>>,
    space: &SpaceName,
    branch: &str,
) -> Result<Output, String> {
    for name in files.keys() {
        if !map.contains_key(name) {
            return Err(format!("{name}: the map file has no entry for it"));
        }
    }
    let keys: BTreeSet<&str> = map.values().map(|m| m.key.name.as_str()).collect();
    let key = match keys.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => (*one).to_owned(),
        _ => return Err("all files of the map use one key name".into()),
    };

    let mut items = Vec::new();
    let mut problems = Vec::new();
    // The key value of each row, by file and lookup value.
    let mut index: Index = BTreeMap::new();
    // The height of each row with a height, by key value.
    let mut heights: BTreeMap<String, i64> = BTreeMap::new();
    let order = order(map);
    let targets = lookup_targets(map, &order);
    for (place, name) in order.iter().enumerate() {
        let Some(bytes) = files.get(*name) else {
            continue;
        };
        let fmap = &map[*name];
        let table = Table::read(name, bytes)?;
        let (required, names): (&[&str], Vec<String>) = match known(name) {
            Some((required, names)) if !names.is_empty() => {
                (required, names.iter().map(|n| (*n).to_owned()).collect())
            }
            Some((required, _)) => (required, vec![fmap.key.column.clone()]),
            None => (&[], vec![fmap.key.column.clone()]),
        };
        for column in required {
            if table.column(column).is_none() {
                return Err(format!("{name}: no column {column}"));
            }
        }
        let column = |header: &str| {
            table
                .column(header)
                .ok_or_else(|| format!("{name}: no column {header}"))
        };
        let key_column = column(&fmap.key.column)?;
        let name_columns = names
            .iter()
            .map(|n| column(n))
            .collect::<Result<Vec<_>, _>>()?;
        let mut specs = Vec::new();
        for (header, spec) in &fmap.columns {
            let at = column(header)?;
            let lookup = if spec.lookup.is_empty() {
                None
            } else {
                let target = lookup_file(map, name, spec, &order[..place])?;
                let columns = spec
                    .lookup
                    .iter()
                    .map(|c| column(c))
                    .collect::<Result<Vec<_>, _>>()?;
                Some((target, columns))
            };
            specs.push((header.as_str(), at, spec, lookup));
        }
        let face = fmap
            .columns
            .iter()
            .find(|(_, s)| s.field.field == "face")
            .and_then(|(h, _)| table.column(h));

        let mut rows = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (line, cells) in &table.rows {
            let origin = format!("{name}:{line}");
            let cells = match cells {
                Ok(cells) => cells,
                Err(message) => {
                    problems.push(RowProblem {
                        origin,
                        message: message.clone(),
                    });
                    continue;
                }
            };
            let cell = |i: usize| cells.get(i).map(String::as_str).unwrap_or_default();
            let id = cell(key_column);
            if id.is_empty() {
                problems.push(RowProblem {
                    origin,
                    message: format!("the key column {} is empty", fmap.key.column),
                });
                continue;
            }
            let key_value = format!("dcim:{name}:{id}");
            match row_item(fmap, &specs, &index, face.map(cell), &cell) {
                Ok((set, refs, allocate)) => {
                    let values: Vec<&str> = name_columns.iter().map(|i| cell(*i)).collect();
                    let mut item = Item {
                        origin,
                        kind: fmap.kind.clone(),
                        key: key_value.clone(),
                        set,
                        refs,
                        state: fmap.state.clone(),
                        allocate,
                        ends: None,
                    };
                    if fmap.edge {
                        let a = item.refs.remove(
                            &FieldPath::new(fmap.kind.clone(), "a").map_err(|e| e.to_string())?,
                        );
                        let b = item.refs.remove(
                            &FieldPath::new(fmap.kind.clone(), "b").map_err(|e| e.to_string())?,
                        );
                        match (a, b) {
                            (Some(a), Some(b)) => item.ends = Some(Ends { a, b }),
                            _ => {
                                problems.push(RowProblem {
                                    origin: item.origin,
                                    message: "an edge needs both ends".into(),
                                });
                                continue;
                            }
                        }
                    }
                    rack_units(&mut item, &heights);
                    if !ids.insert(key_value.clone()) {
                        problems.push(RowProblem {
                            origin: item.origin,
                            message: format!("another row has the id {key_value}"),
                        });
                        continue;
                    }
                    // A lookup with an empty value names no row, so only
                    // rows with all names need an own name.
                    if targets.contains(name) && values.iter().all(|v| !v.is_empty()) {
                        match rows.entry(lookup_value(&values)) {
                            btree_map::Entry::Vacant(entry) => {
                                entry.insert(Named::One(key_value));
                            }
                            btree_map::Entry::Occupied(mut entry) => {
                                // A later lookup of the name fails: it
                                // never picks one of the rows.
                                entry.insert(Named::Many);
                                problems.push(RowProblem {
                                    origin: item.origin,
                                    message: format!("another row has {}", pairs(&names, &values)),
                                });
                                continue;
                            }
                        }
                    }
                    if let Some(height) = field_value(&item.set, "height").and_then(Value::as_i64) {
                        heights.insert(item.key.clone(), height);
                    }
                    items.push(item);
                }
                Err(message) => problems.push(RowProblem { origin, message }),
            }
        }
        index.insert(name, rows);
    }
    Ok(Output {
        file: CommandFile {
            format: FORMAT,
            source: "bembel import csv".into(),
            space: space.clone(),
            branch: branch.to_owned(),
            change_set: None,
            key,
            items,
        },
        problems,
    })
}

fn field_value<'a>(set: &'a Values, field: &str) -> Option<&'a Value> {
    set.iter().find(|(p, _)| p.field == field).map(|(_, v)| v)
}

/// Turns a position in a rack pool into the units `{from, to, face}` of
/// the pool. The height comes from the row or from the row of its `type`;
/// without one the device takes one unit.
fn rack_units(item: &mut Item, heights: &BTreeMap<String, i64>) {
    let of_type = item
        .refs
        .iter()
        .find(|(p, _)| p.field == "type")
        .and_then(|(_, r)| match r {
            KeyRef::Same(key) => heights.get(key).copied(),
            KeyRef::Named { .. } => None,
        });
    let height = field_value(&item.set, "height")
        .and_then(Value::as_i64)
        .or(of_type)
        .unwrap_or(1)
        .max(1);
    for allocation in &mut item.allocate {
        let face = match allocation.pool.rsplit_once(".rack#") {
            Some((_, face @ ("front" | "rear"))) => face.to_owned(),
            _ => continue,
        };
        if let Some(from) = allocation.span.as_i64() {
            allocation.span = json!({"from": from, "to": from + height - 1, "face": face});
        }
    }
}

type Spec<'a> = (
    &'a str,
    usize,
    &'a ColumnSpec,
    Option<(&'a str, Vec<usize>)>,
);
type RowParts = (Values, BTreeMap<FieldPath, KeyRef>, Vec<Allocation>);

/// The values, references and spans of one row.
fn row_item<'a>(
    fmap: &FileMap,
    specs: &[Spec<'a>],
    index: &Index,
    face: Option<&str>,
    cell: &dyn Fn(usize) -> &'a str,
) -> Result<RowParts, String> {
    let mut set = Values::new();
    let mut refs = BTreeMap::new();
    let mut spans = Vec::new();
    for (header, at, spec, lookup) in specs {
        if let Some((target, columns)) = lookup {
            let values: Vec<&str> = columns.iter().map(|i| cell(*i)).collect();
            // A lookup with an empty value sets nothing: a device in stock
            // names a site and a room but no rack.
            if values
                .iter()
                .any(|v| v.is_empty() || spec.ignore.iter().any(|i| i == v))
            {
                continue;
            }
            let rows = index
                .get(target)
                .ok_or_else(|| format!("{target} was not read"))?;
            let key = match rows.get(&lookup_value(&values)) {
                Some(Named::One(key)) => key,
                Some(Named::Many) => {
                    return Err(format!(
                        "more than one row of {target} has {}",
                        pairs(&spec.lookup, &values)
                    ));
                }
                None => {
                    return Err(format!(
                        "no row of {target} has {}",
                        pairs(&spec.lookup, &values)
                    ));
                }
            };
            refs.insert(spec.field.clone(), KeyRef::Same(key.clone()));
            continue;
        }
        let value = cell(*at);
        if value.is_empty() || spec.ignore.iter().any(|i| i == value) {
            continue;
        }
        let compared = column_name(header);
        let default = if INTEGER_COLUMNS.contains(&compared.as_str())
            || INTEGER_COLUMNS.contains(&spec.field.field.as_str())
        {
            ValueType::Integer
        } else {
            ValueType::Text
        };
        let value = typed(
            value,
            spec.value_type.unwrap_or(default),
            spec.unit.as_deref(),
        )
        .map_err(|e| format!("{header}: {e}"))?;
        let pool = match &spec.allocate {
            Some(pool) => Some(pool.clone()),
            None if spec.field.field == "position" => {
                let face = face.filter(|f| !f.is_empty()).unwrap_or("front");
                let face = face.to_lowercase();
                if face != "front" && face != "rear" {
                    return Err(format!("the face {face} is not front or rear"));
                }
                Some(format!("{}.rack#{face}", fmap.kind))
            }
            None => None,
        };
        match pool {
            Some(pool) => spans.push((pool, value, spec.field.clone())),
            None => {
                set.insert(spec.field.clone(), value);
            }
        }
    }
    let mut allocate = Vec::new();
    for (pool, span, field) in spans {
        let allocation = Allocation { pool, span, field };
        let (pool_field, _) = allocation.parts()?;
        if !refs.contains_key(&pool_field) {
            return Err(format!("a position needs {pool_field}"));
        }
        allocate.push(allocation);
    }
    Ok((set, refs, allocate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names_compare_loosely() {
        assert_eq!(column_name("Position (U)"), "position");
        assert_eq!(column_name("A Site"), "a_site");
        assert_eq!(column_name("device-types"), "device_types");
    }

    #[test]
    fn values_are_typed() {
        assert_eq!(
            typed("42", ValueType::Integer, None).unwrap(),
            Value::from(42)
        );
        assert!(typed("4x", ValueType::Integer, None).is_err());
        assert_eq!(
            typed("yes", ValueType::Boolean, None).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            typed("2.5", ValueType::Number, None).unwrap(),
            serde_json::json!(2.5)
        );
        assert_eq!(
            typed("2.5", ValueType::Quantity, Some("m")).unwrap(),
            json!({"value": "2.5", "unit": "m"})
        );
        assert_eq!(
            typed("25 Gbit/s", ValueType::Quantity, Some("m")).unwrap(),
            json!({"value": "25", "unit": "Gbit/s"})
        );
        assert!(typed("2.5", ValueType::Quantity, None).is_err());
        assert!(typed("m", ValueType::Quantity, Some("m")).is_err());
    }
}
