//! `lab_capture`: env-driven dump of (view x size x variant x fixture) of the design.
//! Run through `tests/lab.sh`, which also turns the dumps into PNGs and contact sheets.
use super::{caps::Pane, dump, render_frame, LabCaps, LabState, LabView};
use serde_json::json;
use std::{env, fs, path::PathBuf};

const SIZES: &str = "40x20,60x30,80x24,120x40,200x60";
const VARIANTS: &str = "dark-truecolor,light-truecolor,dark-16,light-16,ascii";

fn var(name: &str, default: &str) -> String {
    env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn list(v: &str) -> Vec<String> {
    v.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_size(s: &str) -> (u16, u16) {
    let (w, h) = s
        .split_once('x')
        .unwrap_or_else(|| panic!("size `{s}` is not WxH"));
    let w: u16 = w.parse().expect("width");
    let h: u16 = h.parse().expect("height");
    assert!(
        w > 0 && h > 0 && w <= 500 && h <= 200,
        "size `{s}` out of range"
    );
    (w, h)
}

fn parse_pane(s: &str) -> Option<Pane> {
    Some(match s {
        "graph" => Pane::Graph,
        "sessions" => Pane::Sessions,
        "files" => Pane::Files,
        "dialog" => Pane::Dialog,
        "" | "auto" => return None,
        other => Pane::Custom(Box::leak(other.to_string().into_boxed_str())),
    })
}

#[test]
#[ignore = "render lab capture; run via tests/lab.sh"]
fn lab_capture() {
    let out = PathBuf::from(env::var("CX_LAB_OUT").expect("CX_LAB_OUT output directory"));
    fs::create_dir_all(&out).expect("create CX_LAB_OUT");

    let sizes: Vec<(u16, u16)> = list(&var("CX_LAB_SIZES", SIZES))
        .iter()
        .map(|s| parse_size(s))
        .collect();
    let variants = list(&var("CX_LAB_VARIANTS", VARIANTS));
    let fixtures = list(&var("CX_LAB_FIXTURES", "typical"));
    let views_spec = var("CX_LAB_VIEWS", "all");
    let focus = parse_pane(&var("CX_LAB_FOCUS", ""));
    let selected: usize = var("CX_LAB_SELECTED", "0")
        .parse()
        .expect("CX_LAB_SELECTED");
    let frame: u32 = var("CX_LAB_FRAME", "0").parse().expect("CX_LAB_FRAME");
    let hover = env::var("CX_LAB_HOVER").ok().and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    });

    let mut entries = Vec::new();
    let mut warnings = 0;
    for fx in &fixtures {
        let state = LabState::fixture(fx)
            .unwrap_or_else(|| panic!("fixture `{fx}` unknown; use small, typical, large"));
        let views: Vec<LabView> = if views_spec == "all" {
            LabView::defaults(&state)
        } else {
            list(&views_spec)
                .iter()
                .map(|v| LabView::parse(v, &state).unwrap_or_else(|| panic!("view `{v}` unknown")))
                .collect()
        };
        for variant in &variants {
            let mut caps = LabCaps::from_variant(variant)
                .unwrap_or_else(|| panic!("variant `{variant}` unknown"));
            caps.focus = focus;
            caps.selected = selected;
            caps.frame = frame;
            caps.hover = hover;
            // CX_LAB_MOTION=<device id>:<thousandths>: a map transition part-way, from
            // that device to the selection.
            if let Some((from, t)) = env::var("CX_LAB_MOTION").ok().and_then(|v| {
                let (f, t) = v.rsplit_once(':')?;
                Some((f.to_string(), t.parse::<u16>().ok()?))
            }) {
                caps.motion = super::Motion {
                    from: state
                        .devices
                        .iter()
                        .position(|d| d.id == from)
                        .map(|i| i as u16),
                    t,
                    ..Default::default()
                };
            }
            // CX_LAB_AMBIENT=<tick>: the ambient life at that tick (packets placed,
            // the halo's pulse).
            caps.motion.ambient = env::var("CX_LAB_AMBIENT").ok().and_then(|v| v.parse().ok());
            // CX_LAB_PING=<device id>:<calls|done|back|lost>:<thousandths>[,...]: pings
            // part-way.
            for (slot, spec) in caps.motion.pings.iter_mut().zip(
                env::var("CX_LAB_PING")
                    .unwrap_or_default()
                    .split(',')
                    .filter(|x| !x.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            ) {
                let mut it = spec.rsplitn(3, ':');
                let (Some(t), Some(tone), Some(id)) = (it.next(), it.next(), it.next()) else {
                    continue;
                };
                let tone = match tone {
                    "calls" => crate::ui::views::PingTone::Calls,
                    "back" => crate::ui::views::PingTone::Back,
                    "lost" => crate::ui::views::PingTone::Lost,
                    _ => crate::ui::views::PingTone::Done,
                };
                *slot = state
                    .devices
                    .iter()
                    .position(|d| d.id == id)
                    .zip(t.parse().ok())
                    .map(|(dev, t)| crate::ui::views::Ping {
                        dev: dev as u16,
                        t,
                        tone,
                    });
            }
            // CX_LAB_ROOT_MOTION=<device id>:<thousandths>: a device switch part-way,
            // the map gliding from that device's.
            if let Some((from, t)) = env::var("CX_LAB_ROOT_MOTION").ok().and_then(|v| {
                let (f, t) = v.rsplit_once(':')?;
                Some((f.to_string(), t.parse::<u16>().ok()?))
            }) {
                caps.motion.from_root = state
                    .devices
                    .iter()
                    .position(|d| d.id == from)
                    .map(|i| i as u16);
                caps.motion.root_t = t;
            }
            for view in &views {
                for &(w, h) in &sizes {
                    let (mut buf, targets) = render_frame(view, &state, &caps, w, h);
                    // CX_LAB_EXPAND=<session id>:<thousandths>: the attach expand from
                    // that session's tile, part-way (0 the tile, 1000 full screen).
                    if let Some((id, t)) = env::var("CX_LAB_EXPAND").ok().and_then(|v| {
                        let (id, t) = v.rsplit_once(':')?;
                        Some((id.to_string(), t.parse::<u16>().ok()?))
                    }) {
                        let tile = targets.iter().find(|t| {
                            t.action.starts_with("tile:") && t.action.ends_with(&format!(":{id}"))
                        });
                        let area = buf.area;
                        let screen = super::mission::landing_screen(&state, &caps, area, &id);
                        if let (Some(tile), Some(screen)) = (tile, screen) {
                            let e = super::mission::ease_out(f32::from(t.min(1000)) / 1000.0);
                            super::mission::render_expand(
                                &state, &caps, area, &mut buf, &screen, tile.area, e,
                            );
                        }
                    }
                    let (rows, lint) = dump::dump(&buf, &caps);
                    let targets: Vec<_> = targets
                        .into_iter()
                        .map(|t| {
                            json!({"x": t.area.x, "y": t.area.y, "w": t.area.width,
                                   "h": t.area.height, "action": t.action})
                        })
                        .collect();
                    let mut stem = format!("{}__{w}x{h}__{variant}", view.slug());
                    if fixtures.len() > 1 || fx != "typical" {
                        stem.push_str(&format!("__{fx}"));
                    }
                    if lint.non_ascii > 0 || lint.color_leaks > 0 {
                        warnings += 1;
                        eprintln!(
                            "lint {stem}: non_ascii={} color_leaks={} {:?}",
                            lint.non_ascii, lint.color_leaks, lint.samples
                        );
                    }
                    let lint_json = json!({"non_ascii": lint.non_ascii,
                        "color_leaks": lint.color_leaks, "samples": lint.samples});
                    let doc = json!({
                        "concept": "mission", "view": view.slug(), "cols": w, "rows": h,
                        "variant": variant, "fixture": fx,
                        "theme": if caps.theme == super::Theme::Dark { "dark" } else { "light" },
                        "color": format!("{:?}", caps.color), "unicode": caps.unicode,
                        "lint": lint_json, "targets": targets, "cells": rows,
                    });
                    fs::write(out.join(format!("{stem}.json")), doc.to_string()).unwrap();
                    fs::write(out.join(format!("{stem}.txt")), dump::text(&buf)).unwrap();
                    entries.push(
                        json!({"stem": stem, "view": view.slug(), "cols": w, "rows": h,
                        "variant": variant, "fixture": fx, "lint": lint_json}),
                    );
                }
            }
        }
    }
    let manifest = json!({
        "concept": "mission",
        "sizes": sizes.iter().map(|(w, h)| format!("{w}x{h}")).collect::<Vec<_>>(),
        "variants": variants, "fixtures": fixtures, "entries": entries,
    });
    fs::write(out.join("manifest.json"), manifest.to_string()).unwrap();
    eprintln!(
        "lab_capture: {} frames -> {} ({warnings} with lint warnings)",
        entries.len(),
        out.display()
    );
}
