//! One export build: snapshot, model, files, bundle, report.
//! See `design/integrations#build`.
//!
//! This file holds the pure steps: from a model and the state of the build
//! before to the files, the serials and the report. [`run`] adds the
//! database steps.

use std::collections::BTreeMap;

use bembel_core::dto::exports::{
    BuildError, BuildReport, FailedPart, FileCounts, HeldBack, TargetDeclaration, TargetKind,
    TargetName,
};
use bembel_engine::export::{DhcpModel, DnsModel, Skipped};
use jiff::civil::Date;

use crate::bind::{self, RenderedZone};
use crate::bundle::{Files, sha256_hex};
use crate::git::{self, GitRow, Previous};
use crate::kea::{self, Family};

mod run;

pub use run::{Mode, run};

/// The serial of a zone and the hash of its body. A build raises the
/// serial only when the body changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialState {
    pub serial: u32,
    /// `None`: unknown, for example after a puller reported a higher serial.
    pub body_hash: Option<String>,
}

/// The first serial of a day: `YYYYMMDD00`.
pub fn day_serial(today: Date) -> u32 {
    u32::from(today.year().unsigned_abs()) * 1_000_000
        + u32::from(today.month().unsigned_abs()) * 10_000
        + u32::from(today.day().unsigned_abs()) * 100
}

/// The serial rule: `max(last serial + 1, YYYYMMDD00)` when the body
/// changed; the last serial when it did not.
pub fn next_serial(last: Option<&SerialState>, body_hash: &str, today: Date) -> u32 {
    match last {
        Some(last) if last.body_hash.as_deref() == Some(body_hash) => last.serial,
        Some(last) => last.serial.saturating_add(1).max(day_serial(today)),
        None => day_serial(today),
    }
}

/// What the build reads beside the model.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub target: &'a TargetName,
    pub declaration: &'a TargetDeclaration,
    pub today: Date,
    /// The files of the build that the target serves now.
    pub previous: &'a Files,
    /// `git`: the thing of each file of that build, by path.
    pub previous_paths: &'a BTreeMap<String, String>,
    /// The serial state of each zone, by `<view>/<zone>`.
    pub serials: &'a BTreeMap<String, SerialState>,
}

/// The content of a target at one snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Dns(DnsModel),
    Dhcp(DhcpModel),
    Git(Vec<GitRow>),
}

/// The result of the pure steps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rendered {
    pub files: Files,
    /// `git`: the thing of each file, by path.
    pub paths: BTreeMap<String, String>,
    /// The serial of each zone in the files, by `<view>/<zone>`.
    pub serials: BTreeMap<String, SerialState>,
    pub report: BuildReport,
}

impl Rendered {
    /// The served serial of each zone: the manifest member.
    pub fn manifest_serials(&self) -> BTreeMap<String, u32> {
        self.serials
            .iter()
            .map(|(zone, state)| (zone.clone(), state.serial))
            .collect()
    }
}

fn held_back(skipped: &[Skipped]) -> Vec<HeldBack> {
    skipped
        .iter()
        .map(|s| HeldBack {
            thing: s.thing.to_string(),
            reason: s.reason.clone(),
        })
        .collect()
}

/// The file counts of new files against old ones.
pub fn counts(old: &Files, new: &Files) -> FileCounts {
    let mut counts = FileCounts::default();
    for (path, data) in new {
        match old.get(path) {
            None => counts.added += 1,
            Some(before) if before != data => counts.changed += 1,
            Some(_) => {}
        }
    }
    counts.deleted = old.keys().filter(|p| !new.contains_key(*p)).count() as u32;
    counts
}

fn base_dir(declaration: &TargetDeclaration) -> &str {
    declaration
        .settings
        .get("base_dir")
        .and_then(|v| v.as_str())
        .unwrap_or(bind::DEFAULT_BASE_DIR)
}

fn render_dns(cx: &Context<'_>, model: &DnsModel) -> Result<Rendered, BuildError> {
    let target = cx.target.as_str();
    let mut out = Rendered::default();
    out.report.held_back = held_back(&model.skipped);
    let mut views: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for zone in &model.zones {
        let name = bind::check_name(&zone.name, false).unwrap_or_else(|_| zone.name.clone());
        let key = bind::zone_key(&zone.view, &name);
        let result = if out.serials.contains_key(&key) {
            Err(format!("the zone {key} is in the model twice"))
        } else {
            bind::render_zone(zone, 0, target).and_then(|probe| {
                let hash = sha256_hex(probe.body.as_bytes());
                let serial = next_serial(cx.serials.get(&key), &hash, cx.today);
                let rendered: RenderedZone = bind::render_zone(zone, serial, target)?;
                Ok((
                    rendered,
                    SerialState {
                        serial,
                        body_hash: Some(hash),
                    },
                ))
            })
        };
        match result {
            Ok((rendered, state)) => {
                let path = bind::zone_path(&rendered.view, &rendered.zone);
                out.files.insert(path, rendered.text.into_bytes());
                out.serials.insert(key, state);
                views.entry(rendered.view).or_default().push(rendered.zone);
            }
            Err(reason) => {
                let path = bind::zone_path(&zone.view, &name);
                let old = cx
                    .previous
                    .get(&path)
                    .filter(|_| !out.serials.contains_key(&key));
                let kept = old.is_some() && bind::is_view_name(&zone.view);
                if let (true, Some(data)) = (kept, old) {
                    // The manifest names the serial in the kept file.
                    let serial = std::str::from_utf8(data)
                        .ok()
                        .and_then(|text| bind::ZoneText::parse(text).ok())
                        .map(|zone| zone.soa.serial);
                    let state = cx.serials.get(&key);
                    out.files.insert(path, data.clone());
                    out.serials.insert(
                        key.clone(),
                        SerialState {
                            serial: serial.or(state.map(|s| s.serial)).unwrap_or_default(),
                            body_hash: state.and_then(|s| s.body_hash.clone()),
                        },
                    );
                    views
                        .entry(zone.view.clone())
                        .or_default()
                        .push(name.clone());
                }
                out.report.failed.push(FailedPart {
                    name: key,
                    reason,
                    kept,
                });
            }
        }
    }
    for (view, zones) in views {
        let conf = bind::render_conf(target, &view, &zones, base_dir(cx.declaration)).map_err(
            |message| BuildError {
                code: "export.settings".into(),
                message,
            },
        )?;
        out.files.insert(bind::conf_path(&view), conf.into_bytes());
    }
    Ok(out)
}

fn render_dhcp(cx: &Context<'_>, model: &DhcpModel, family: Family) -> Rendered {
    let previous = cx.previous.get(family.file()).map(Vec::as_slice);
    let fragment = kea::render(model, family, previous);
    let mut out = Rendered::default();
    out.report.held_back = held_back(&model.skipped);
    out.report.failed = fragment
        .failed
        .into_iter()
        .map(|f| FailedPart {
            name: format!("subnet {}", f.id),
            reason: f.reason,
            kept: f.kept,
        })
        .collect();
    out.files
        .insert(family.file().into(), fragment.text.into_bytes());
    out
}

/// Renders the files of a target. An error stops the build; the report of
/// a failed build names it.
pub fn render(cx: &Context<'_>, content: &Content) -> Result<Rendered, BuildError> {
    let kind = cx.declaration.kind;
    let mut out = match (kind, content) {
        (TargetKind::Bind, Content::Dns(model)) => render_dns(cx, model)?,
        (TargetKind::KeaDhcp4, Content::Dhcp(model)) => render_dhcp(cx, model, Family::V4),
        (TargetKind::KeaDhcp6, Content::Dhcp(model)) => render_dhcp(cx, model, Family::V6),
        (TargetKind::Git | TargetKind::ChefDataBag, Content::Git(rows)) => {
            let set = git::render(
                cx.declaration,
                rows,
                Previous {
                    files: cx.previous,
                    paths: cx.previous_paths,
                },
            )?;
            let mut out = Rendered {
                files: set.files,
                paths: set.paths,
                ..Rendered::default()
            };
            out.report.held_back = set.held_back;
            out
        }
        _ => {
            return Err(BuildError {
                code: "export.model".into(),
                message: format!("the source gave a model of another kind than {kind}"),
            });
        }
    };
    out.report.files = counts(cx.previous, &out.files);
    Ok(out)
}

/// The files of a pin: the content of an older build with higher serials.
/// `serials` is the serial state now; each zone gets the next serial.
pub fn repin(
    files: &Files,
    serials: &BTreeMap<String, SerialState>,
    today: Date,
) -> Result<Rendered, BuildError> {
    let fail = |message: String| BuildError {
        code: "export.pin".into(),
        message,
    };
    let mut out = Rendered {
        files: files.clone(),
        ..Rendered::default()
    };
    for (path, data) in files {
        let Some(rest) = path.strip_prefix("zones/") else {
            continue;
        };
        let Some((view, file)) = rest.split_once('/') else {
            continue;
        };
        let Some(zone) = file.strip_suffix(".zone") else {
            continue;
        };
        let key = bind::zone_key(view, zone);
        let text = std::str::from_utf8(data).map_err(|_| fail(format!("{path} is not text")))?;
        let body = bind::restamp(text, 0).map_err(|e| fail(format!("{path}: {e}")))?;
        let last = serials.get(&key).map_or(0, |s| s.serial);
        let serial = last.saturating_add(1).max(day_serial(today));
        let restamped = bind::restamp(text, serial).map_err(|e| fail(format!("{path}: {e}")))?;
        out.files.insert(path.clone(), restamped.into_bytes());
        out.serials.insert(
            key,
            SerialState {
                serial,
                body_hash: Some(sha256_hex(body.as_bytes())),
            },
        );
    }
    out.report.files = counts(files, &out.files);
    Ok(out)
}

#[cfg(test)]
mod tests;
