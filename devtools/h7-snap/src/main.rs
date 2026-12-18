//! `h7-snap`: TUI snapshot grids compared and drawn.
//!
//! ```text
//! h7-snap render <file.snap> -o <file.png>
//! h7-snap check  --baseline <dir> --current <dir> [--json]
//! h7-snap report --base <dir> --head <dir> --out <dir>
//! ```
//!
//! `check` exits 1 when any scene differs (added and removed ones too)
//! and prints where; `report` writes `<scene>/{before,after,diff}.png` for
//! each scene that differs and `summary.json`. Exit 2 is a usage or input
//! error.

use std::path::PathBuf;
use std::process::ExitCode;

use h7_snap::diff::SceneDiff;
use h7_snap::grid::parse;
use h7_snap::render::{Fonts, RenderOpts, encode_png, render};
use h7_snap::report::{check_text, compare, load_dir, report, scene_json};

const USAGE: &str = "usage:
  h7-snap render <file.snap> -o <file.png>
  h7-snap check  --baseline <dir> --current <dir> [--json]
  h7-snap report --base <dir> --head <dir> --out <dir>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("h7-snap: {e}");
            ExitCode::from(2)
        }
    }
}

/// The value after `flag`, if given once.
fn flag(args: &[String], flag: &str) -> Option<PathBuf> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(PathBuf::from)
}

fn need(args: &[String], name: &str) -> Result<PathBuf, String> {
    flag(args, name).ok_or_else(|| format!("{name} is needed\n{USAGE}"))
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    match args.first().map(String::as_str) {
        Some("render") => {
            let input = args.get(1).ok_or(USAGE)?;
            let out = need(args, "-o")?;
            let text = std::fs::read_to_string(input).map_err(|e| format!("{input}: {e}"))?;
            let grid = parse(&text).map_err(|e| format!("{input}: {e}"))?;
            let fonts = Fonts::bundled()?;
            let (image, warnings) = render(&grid, &fonts, &RenderOpts::default());
            for w in warnings {
                eprintln!("warning: {w}");
            }
            std::fs::write(&out, encode_png(&image)?)
                .map_err(|e| format!("{}: {e}", out.display()))?;
            Ok(ExitCode::SUCCESS)
        }
        Some("check") => {
            let base = load_dir(&need(args, "--baseline")?)?;
            let head = load_dir(&need(args, "--current")?)?;
            let scenes = compare(&base, &head);
            let differ = scenes.iter().any(|(_, d)| *d != SceneDiff::Same);
            if args.iter().any(|a| a == "--json") {
                let listed: Vec<_> = (scenes.iter())
                    .filter(|(_, d)| *d != SceneDiff::Same)
                    .map(|(name, d)| scene_json(name, d))
                    .collect();
                let summary = serde_json::json!({"v": 1, "total": scenes.len(), "scenes": listed});
                println!("{summary}");
            } else {
                print!("{}", check_text(&scenes, &base, &head));
            }
            Ok(if differ {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        }
        Some("report") => {
            let base = load_dir(&need(args, "--base")?)?;
            let head = load_dir(&need(args, "--head")?)?;
            let out = need(args, "--out")?;
            let fonts = Fonts::bundled()?;
            let summary = report(&base, &head, &out, &fonts, &RenderOpts::default())?;
            let changed = summary["scenes"].as_array().map_or(0, Vec::len);
            println!(
                "{changed} of {} scenes differ; report in {}",
                summary["total"],
                out.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(USAGE.to_string()),
    }
}
