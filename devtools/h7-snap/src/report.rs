//! Folders of `.snap` files compared scene by scene: the check (text) and
//! the report (pictures and `summary.json`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::diff::{Region, SceneDiff, diff};
use crate::grid::{Grid, MAX_FILE, parse, valid_scene};
use crate::render::{Fonts, RenderOpts, encode_png, highlight, render};

/// The most scenes a folder may hold.
pub const MAX_SCENES: usize = 200;

/// A `.snap` file's text: a regular file (not a link) of at most
/// [`MAX_FILE`] bytes.
pub fn read_snap(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let at = |e: std::io::Error| format!("{}: {e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(at)?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    let mut text = String::new();
    let file = fs::File::open(path).map_err(at)?;
    file.take(MAX_FILE + 1)
        .read_to_string(&mut text)
        .map_err(at)?;
    if text.len() as u64 > MAX_FILE {
        return Err(format!("{}: larger than {MAX_FILE} bytes", path.display()));
    }
    Ok(text)
}

/// Every `<scene>.snap` and `<scene>.<label>.snap` in `dir` (none if it
/// does not exist), by file name without `.snap`.
pub fn load_dir(dir: &Path) -> Result<BTreeMap<String, Grid>, String> {
    let mut out = BTreeMap::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        let Some(name) =
            (path.file_name().and_then(|n| n.to_str())).and_then(|n| n.strip_suffix(".snap"))
        else {
            continue;
        };
        // `<scene>.snap`, or `<scene>.<label>.snap` for a frame the scene
        // took on the way.
        let (scene, label) = match name.split_once('.') {
            Some((scene, label)) => (scene, Some(label)),
            None => (name, None),
        };
        if !valid_scene(scene) || label.is_some_and(|l| !valid_scene(l)) {
            return Err(format!("{}: not a scene name", path.display()));
        }
        if out.len() == MAX_SCENES {
            return Err(format!("{}: more than {MAX_SCENES} scenes", dir.display()));
        }
        let text = read_snap(&path)?;
        let grid = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if grid.scene != scene {
            return Err(format!(
                "{}: holds scene {}, not {scene}",
                path.display(),
                grid.scene
            ));
        }
        out.insert(name.to_string(), grid);
    }
    Ok(out)
}

/// Each scene of either side, and how it changed from `base` to `head`.
pub fn compare(
    base: &BTreeMap<String, Grid>,
    head: &BTreeMap<String, Grid>,
) -> Vec<(String, SceneDiff)> {
    let names: BTreeSet<&String> = base.keys().chain(head.keys()).collect();
    (names.into_iter())
        .map(|name| {
            let d = match (base.get(name), head.get(name)) {
                (Some(b), Some(h)) => diff(b, h),
                (None, Some(_)) => SceneDiff::Added,
                (Some(_), None) => SceneDiff::Removed,
                (None, None) => SceneDiff::Same,
            };
            (name.clone(), d)
        })
        .collect()
}

/// `rows 37-38, cols 1-128`, counted from 1.
pub fn where_text(r: &Region) -> String {
    let span = |from: u16, n: u16| {
        if n == 1 {
            format!("{}", from + 1)
        } else {
            format!("{}-{}", from + 1, from + n)
        }
    };
    let rows = span(r.rect.row, r.rect.rows);
    let cols = span(r.rect.col, r.rect.cols);
    let rw = if r.rect.rows == 1 { "row" } else { "rows" };
    let cw = if r.rect.cols == 1 { "col" } else { "cols" };
    format!("{rw} {rows}, {cw} {cols}")
}

fn region_json(r: &Region) -> Value {
    json!({
        "n": r.n,
        "row": r.rect.row,
        "col": r.rect.col,
        "rows": r.rect.rows,
        "cols": r.rect.cols,
        "kind": r.kind.name(),
        "where": where_text(r),
        "before": r.before,
        "after": r.after,
    })
}

/// One scene in `summary.json`, without its files.
pub fn scene_json(name: &str, d: &SceneDiff) -> Value {
    let mut scene = json!({"name": name, "diff": d.name(), "regions": []});
    match d {
        SceneDiff::Changed(regions) => {
            scene["regions"] = regions.iter().map(region_json).collect();
        }
        SceneDiff::Resized { before, after } => {
            scene["size"] = json!({"before": [before.0, before.1], "after": [after.0, after.1]});
        }
        _ => {}
    }
    scene
}

/// The check as text: each scene that differs, its regions and their
/// text, and the masks in use.
pub fn check_text(
    scenes: &[(String, SceneDiff)],
    base: &BTreeMap<String, Grid>,
    head: &BTreeMap<String, Grid>,
) -> String {
    let mut out = String::new();
    let mut differ = 0;
    for (name, d) in scenes {
        match d {
            SceneDiff::Same => continue,
            SceneDiff::Added => out.push_str(&format!("{name}: added (no baseline)\n")),
            SceneDiff::Removed => out.push_str(&format!("{name}: removed (baseline only)\n")),
            SceneDiff::Resized { before, after } => out.push_str(&format!(
                "{name}: resized from {}x{} to {}x{}\n",
                before.0, before.1, after.0, after.1
            )),
            SceneDiff::Changed(regions) => {
                out.push_str(&format!("{name}: changed\n"));
                for r in regions {
                    out.push_str(&format!(
                        "  {}: {} ({})\n",
                        r.n,
                        where_text(r),
                        r.kind.name()
                    ));
                    for line in &r.before {
                        out.push_str(&format!("    - {line}\n"));
                    }
                    for line in &r.after {
                        out.push_str(&format!("    + {line}\n"));
                    }
                }
            }
        }
        differ += 1;
    }
    for (side, grids) in [("baseline", base), ("current", head)] {
        for (name, g) in grids {
            for m in &g.masks {
                out.push_str(&format!(
                    "mask in {side} {name}: row {} col {} ({}x{})\n",
                    m.row, m.col, m.cols, m.rows
                ));
            }
        }
    }
    out.push_str(&format!("{differ} of {} scenes differ\n", scenes.len()));
    out
}

/// Writes `<out>/<scene>/{before,after,diff}.png` for each scene that
/// differs, and `<out>/summary.json`. Returns the summary.
pub fn report(
    base: &BTreeMap<String, Grid>,
    head: &BTreeMap<String, Grid>,
    out: &Path,
    fonts: &Fonts,
    opts: &RenderOpts,
) -> Result<Value, String> {
    let scenes = compare(base, head);
    let mut warnings: Vec<String> = Vec::new();
    let mut listed = Vec::new();
    let mut same = 0;
    for (name, d) in &scenes {
        if *d == SceneDiff::Same {
            same += 1;
            continue;
        }
        let dir = out.join(name);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut drawn = |grid: &Grid| {
            let (image, w) = render(grid, fonts, opts);
            warnings.extend(w);
            image
        };
        let before = base.get(name).map(&mut drawn);
        let after = head.get(name).map(&mut drawn);
        let mut files = Vec::new();
        let mut save = |file: &str, image: &crate::render::Image| -> Result<(), String> {
            let png = encode_png(image)?;
            fs::write(dir.join(file), png).map_err(|e| format!("{file}: {e}"))?;
            files.push(file.to_string());
            Ok(())
        };
        match (&before, &after) {
            (Some(b), Some(a)) => {
                let (marked, changed) = highlight(b, a, d, fonts, opts);
                save("before.png", &marked)?;
                save("after.png", a)?;
                save("diff.png", &changed)?;
            }
            (Some(b), None) => save("before.png", b)?,
            (None, Some(a)) => save("after.png", a)?,
            (None, None) => {}
        }
        let mut scene = scene_json(name, d);
        scene["files"] = json!(files);
        listed.push(scene);
    }
    warnings.sort();
    warnings.dedup();
    let summary = json!({
        "v": 1,
        "total": scenes.len(),
        "same": same,
        "scenes": listed,
        "warnings": warnings,
    });
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let text = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
    fs::write(out.join("summary.json"), text + "\n").map_err(|e| e.to_string())?;
    Ok(summary)
}
