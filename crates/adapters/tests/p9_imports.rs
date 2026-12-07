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
