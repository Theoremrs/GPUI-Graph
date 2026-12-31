//! Generate the GPUI Graph Git illustration review sheet SVG from the single-source
//! vector geometry in `gpui_graph_history::icons`.
//!
//! Usage:
//!   cargo run --locked -p gpui-graph-history --example sheet > docs/git-illustrations-sheet.svg
//!   cargo run --locked -p gpui-graph-history --example sheet -- docs/git-illustrations-sheet.svg

use std::env;
use std::fs;
use std::path::PathBuf;

use gpui_graph_history::icons::{default_catalog, render_review_sheet_svg};

fn main() {
    let svg = render_review_sheet_svg(&default_catalog());
    if let Some(path) = env::args_os().nth(1).map(PathBuf::from) {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).expect("create review sheet parent directory");
        }
        fs::write(&path, svg).expect("write review sheet SVG");
        eprintln!("wrote {}", path.display());
    } else {
        print!("{svg}");
    }
}
