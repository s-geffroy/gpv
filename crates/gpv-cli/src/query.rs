//! `gpv query BASE QUERY [options]`: runs a VQL query, read-only, and
//! prints the page as JSON (FIN12).

use gpv_core::store::Base;
use gpv_core::vql::exec::{Budget, Options, run};
use gpv_core::vql::{Query, Verify, parse};

pub(crate) const USAGE: &str = "usage: gpv query BASE QUERY [--json] [--after CURSOR] \
[--reference] [--budget N] [--partial] [--ir] [--verify none|sample|full] [--certify] [--seed N] \
[--unknown]\n  QUERY is VQL text, or GP-V-IR JSON with --json (`-` reads stdin)\n  --ir prints the \
compiled GP-V-IR and does not run\n  --verify sample (default) replays 32 versions on their record, \
none replays none, full answers the whole query again without index and compares (exits in error on \
a difference); --certify is --verify full\n  --seed N replays the sample of excluded versions\n  --unknown lists the versions \
where the filter is unknown";

pub(crate) fn run_cli(args: &[String]) -> Result<(), String> {
    let [dir, text, flags @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut json = false;
    let mut ir = false;
    let mut opt = Options::default();
    let mut after = None;
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--json" => json = true,
            "--ir" => ir = true,
            "--reference" => opt.reference = true,
            "--partial" => opt.budget.partial = true,
            "--certify" => opt.certify = true,
            "--verify" => {
                let v = it.next().ok_or(USAGE)?;
                opt.verify = match v.as_str() {
                    "none" => Verify::None,
                    "sample" => Verify::Sample,
                    "full" => Verify::Full,
                    _ => return Err(format!("--verify {v}: none, sample or full")),
                };
            }
            "--unknown" => opt.list_unknown = true,
            "--seed" => {
                let n = it.next().ok_or(USAGE)?;
                opt.seed = Some(n.parse().map_err(|_| format!("--seed {n}"))?);
            }
            "--after" => after = Some(it.next().ok_or(USAGE)?.clone()),
            "--budget" => {
                let n = it.next().ok_or(USAGE)?;
                opt.budget = Budget {
                    max_versions: Some(n.parse().map_err(|_| format!("--budget {n}"))?),
                    ..opt.budget
                };
            }
            other => return Err(format!("unknown option {other}\n{USAGE}")),
        }
    }
    let source = if text == "-" {
        std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?
    } else {
        text.clone()
    };
    let mut q: Query = if json {
        gpv_core::vql::from_ir(&source).map_err(|e| e.to_string())?
    } else {
        parse(&source).map_err(|e| gpv_core::vql::pointed(&source, &e))?
    };
    if after.is_some() {
        q.after = after;
    }
    if ir {
        println!(
            "{}",
            serde_json::to_string_pretty(&q).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let base = Base::open(std::path::Path::new(dir)).map_err(|e| e.to_string())?;
    let page = run(&base, &q, &opt).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&page).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// `gpv language`: VQL described by the engine.
pub(crate) fn language_cli() -> Result<(), String> {
    let v = gpv_core::vql::describe::language();
    println!(
        "{}",
        serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// `gpv explore BASE FEN [--include-setup] [--dedup-links] [--move SAN]
/// [--limit N] [--offset N]`: the unfiltered explorer (EXP01), as JSON.
pub(crate) fn explore_cli(args: &[String]) -> Result<(), String> {
    use gpv_core::explorer::ExploreOptions;
    const USE: &str = "usage: gpv explore BASE FEN [--include-setup] [--dedup-links] [--exact] [--move SAN] [--limit N] [--offset N]";
    let [dir, fen, flags @ ..] = args else {
        return Err(USE.into());
    };
    let mut o = ExploreOptions::default();
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--include-setup" => o.include_setup = true,
            "--dedup-links" => o.dedup_links = true,
            "--exact" => o.exact = true,
            "--move" => o.games_move = Some(it.next().ok_or(USE)?.clone()),
            "--limit" => {
                let n = it.next().ok_or(USE)?;
                o.games_limit = Some(n.parse().map_err(|_| format!("--limit {n}"))?);
            }
            "--offset" => {
                let n = it.next().ok_or(USE)?;
                o.games_offset = n.parse().map_err(|_| format!("--offset {n}"))?;
            }
            other => return Err(format!("unknown option {other}\n{USE}")),
        }
    }
    let base = Base::open(std::path::Path::new(dir)).map_err(|e| e.to_string())?;
    let e = base.explore(fen, &o).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&e).map_err(|e| e.to_string())?
    );
    Ok(())
}
