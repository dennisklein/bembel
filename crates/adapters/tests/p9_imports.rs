//! The import fixtures give the expected command files.

use std::collections::BTreeMap;
use std::path::Path;

use bembel_adapters::command_file::{CommandFile, RowProblem};
use bembel_adapters::{csv_import, ona};

fn fixtures(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn report(files: &[&CommandFile], problems: &[RowProblem]) -> String {
    let mut out = String::new();
    for file in files {
        out.push_str(&format!("==> command file of {}\n", file.space));
        out.push_str(&String::from_utf8(file.to_bytes()).unwrap());
    }
    out.push_str("==> row problems\n");
    for problem in problems {
        out.push_str(&format!("{problem}\n"));
    }
    out
}

#[test]
fn the_dcim_fixture_gives_its_command_file() {
    let dir = fixtures("dcim");
    let map =
        csv_import::read_map(&std::fs::read_to_string(dir.join("map.yaml")).unwrap()).unwrap();
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "csv") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            files.insert(name, std::fs::read(&path).unwrap());
        }
    }
    let out = csv_import::convert(&map, &files, &"phy".parse().unwrap(), "import/dcim").unwrap();
    out.file.check().unwrap();
    // The rows of a second run give the same bytes.
    let again = csv_import::convert(&map, &files, &"phy".parse().unwrap(), "import/dcim").unwrap();
    assert_eq!(out.file.to_bytes(), again.file.to_bytes());
    insta::assert_snapshot!(report(&[&out.file], &out.problems));
}

#[test]
fn a_dcim_file_without_a_required_column_stops_the_import() {
    let dir = fixtures("dcim");
    let map =
        csv_import::read_map(&std::fs::read_to_string(dir.join("map.yaml")).unwrap()).unwrap();
    let files = BTreeMap::from([("sites.csv".to_owned(), b"Id,Label\n1,site-a\n".to_vec())]);
    let error =
        csv_import::convert(&map, &files, &"phy".parse().unwrap(), "import/dcim").unwrap_err();
    assert!(error.contains("no column name"), "{error}");
}

/// Converts DCIM files with the map of the fixture.
fn dcim(files: &[(&str, &[u8])]) -> csv_import::Output {
    let dir = fixtures("dcim");
    let map =
        csv_import::read_map(&std::fs::read_to_string(dir.join("map.yaml")).unwrap()).unwrap();
    let files = files
        .iter()
        .map(|(name, data)| ((*name).to_owned(), data.to_vec()))
        .collect();
    csv_import::convert(&map, &files, &"phy".parse().unwrap(), "import/dcim").unwrap()
}

fn keys(out: &csv_import::Output) -> Vec<&str> {
    out.file.items.iter().map(|i| i.key.as_str()).collect()
}

fn problems(out: &csv_import::Output) -> Vec<String> {
    out.problems.iter().map(ToString::to_string).collect()
}

const SITES: &[u8] = b"Id,Name\n1,site-a\n";
const ROOMS: &[u8] = b"Id,Site,Name\n11,site-a,hall-1\n";

#[test]
fn a_duplicate_name_never_links_a_row_to_a_dropped_row() {
    let out = dcim(&[
        ("sites.csv", SITES),
        ("rooms.csv", ROOMS),
        (
            "racks.csv",
            b"Id,Site,Room,Name,Height\n\
              21,site-a,hall-1,R07,42\n22,site-a,hall-1,R07,42\n23,site-a,hall-1,R08,42\n",
        ),
        (
            "devices.csv",
            b"Id,Site,Room,Rack,Name,Position (U),Face,Vendor,Model,Serial\n\
              41,site-a,hall-1,R07,cn-017,,,,,\n42,site-a,hall-1,R08,cn-018,,,,,\n",
        ),
    ]);
    out.file.check().unwrap();
    assert_eq!(
        keys(&out),
        [
            "dcim:sites.csv:1",
            "dcim:rooms.csv:11",
            "dcim:racks.csv:21",
            "dcim:racks.csv:23",
            "dcim:devices.csv:42",
        ]
    );
    assert_eq!(
        problems(&out),
        [
            "racks.csv:3: another row has site=site-a, room=hall-1, name=R07",
            "devices.csv:2: more than one row of racks.csv has Site=site-a, Room=hall-1, Rack=R07",
        ]
    );
    let device = out.file.items.last().unwrap();
    let rack = serde_json::to_value(&device.refs).unwrap();
    assert_eq!(rack["physical/device.rack"], "dcim:racks.csv:23");
}

#[test]
fn cables_without_a_label_or_with_one_label_all_import() {
    let out = dcim(&[
        ("sites.csv", SITES),
        ("rooms.csv", ROOMS),
        (
            "devices.csv",
            b"Id,Site,Room,Rack,Name,Position (U),Face,Vendor,Model,Serial\n\
              41,site-a,hall-1,,cn-017,,,,,\n42,site-a,hall-1,,sw-01,,,,,\n",
        ),
        (
            "ports.csv",
            b"Id,Site,Room,Device,Name,Media,Speed\n\
              51,site-a,hall-1,cn-017,eno1,,\n52,site-a,hall-1,cn-017,eno2,,\n\
              53,site-a,hall-1,sw-01,swp1,,\n54,site-a,hall-1,sw-01,swp2,,\n",
        ),
        (
            "cables.csv",
            b"Id,A Site,A Room,A Device,A Port,B Site,B Room,B Device,B Port,Media,Length,Label\n\
              61,site-a,hall-1,cn-017,eno1,site-a,hall-1,sw-01,swp1,dac,2,\n\
              62,site-a,hall-1,cn-017,eno2,site-a,hall-1,sw-01,swp2,dac,2,\n\
              63,site-a,hall-1,cn-017,eno1,site-a,hall-1,sw-01,swp2,dac,2,C-0001\n\
              64,site-a,hall-1,cn-017,eno2,site-a,hall-1,sw-01,swp1,dac,2,C-0001\n",
        ),
    ]);
    out.file.check().unwrap();
    assert_eq!(problems(&out), Vec::<String>::new());
    let cables: Vec<&str> = keys(&out)
        .into_iter()
        .filter(|k| k.starts_with("dcim:cables.csv:"))
        .collect();
    assert_eq!(
        cables,
        [
            "dcim:cables.csv:61",
            "dcim:cables.csv:62",
            "dcim:cables.csv:63",
            "dcim:cables.csv:64",
        ]
    );
}

#[test]
fn a_malformed_row_stays_out_and_the_other_rows_import() {
    let out = dcim(&[(
        "sites.csv",
        b"Id,Name\n1,site-a\n2\n3,site-c\n4,site-\xff\n5,site-e,extra\n6,site-f\n",
    )]);
    out.file.check().unwrap();
    assert_eq!(
        keys(&out),
        ["dcim:sites.csv:1", "dcim:sites.csv:3", "dcim:sites.csv:6"]
    );
    assert_eq!(
        problems(&out),
        [
            "sites.csv:3: the number of cells is 1, not 2",
            "sites.csv:5: the cell of column Name is not UTF-8",
            "sites.csv:6: the number of cells is 3, not 2",
        ]
    );
}

#[test]
fn the_ona_fixture_gives_its_command_files() {
    let dir = fixtures("ona");
    let map = ona::read_map(&std::fs::read_to_string(dir.join("map.yaml")).unwrap()).unwrap();
    let mut tables = ona::Tables::new();
    for table in ona::TABLES {
        let text = std::fs::read_to_string(dir.join(format!("{table}.tsv"))).unwrap();
        tables.insert((*table).to_owned(), ona::read_tsv(&text).unwrap());
    }
    let out = ona::convert(
        &tables,
        &map,
        &"cfg".parse().unwrap(),
        &"net".parse().unwrap(),
        "import/ona",
    );
    out.cfg.check().unwrap();
    out.net.check().unwrap();
    insta::assert_snapshot!(report(&[&out.cfg, &out.net], &out.problems));
}
