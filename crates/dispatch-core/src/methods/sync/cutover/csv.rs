//! `import.csv` (N3): a tracker's CSV export (Linear's, Jira's, or any
//! file with a title column) onto a board, through the same plan and the
//! same methods as the Linear import. Issues are linked as `csv:<id>`, so
//! running it again makes nothing new and the Linear sync never pairs
//! them. Operator only: the core reads the file.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use integrate::linear::csv;
use integrate::linear::plan::{self, Count};
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Applied, apply, have};
use crate::methods::task::board::Board;

/// The largest file read.
const MAX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CsvParams {
    project: String,
    /// The CSV file.
    file: String,
    /// Read the file and answer what would come over, changing nothing.
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CsvImported {
    /// Per kind (`issues`, `people`, `labels`, `statuses`, `links`): how
    /// many the file has, how many the board held, and how many came over.
    counts: BTreeMap<String, Count>,
    applied: Applied,
    /// Rows, due dates and parents left out, and why.
    skipped: Vec<String>,
    /// Steps a fresh plan still finds afterwards: 0 when all came over.
    remaining: usize,
}

fn text_of(path: &str) -> Result<String, RpcError> {
    let file =
        std::fs::File::open(path).map_err(|e| RpcError::invalid_params(format!("{path}: {e}")))?;
    let mut text = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| RpcError::invalid_params(format!("{path}: {e}")))?;
    if text.len() as u64 > MAX_BYTES {
        return Err(RpcError::invalid_params(format!(
            "{path} is over {} MiB",
            MAX_BYTES / 1024 / 1024
        )));
    }
    Ok(text)
}

fn import(board: &Board, ctx: &Ctx<'_>, p: &CsvParams) -> Result<CsvImported, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let export = csv::read(&text_of(&p.file)?)
        .map_err(|e| RpcError::invalid_params(format!("{}: {e}", p.file)))?;
    let planned = plan::plan(&export, &have(board, ctx, &project, BTreeSet::new())?);
    let mut out = CsvImported {
        skipped: export.truncated.clone(),
        ..CsvImported::default()
    };
    if !p.dry_run {
        out.applied = apply(board, ctx, &project, &planned);
        let again = plan::plan(&export, &have(board, ctx, &project, BTreeSet::new())?);
        out.remaining = again.steps.len();
    }
    out.counts = planned.counts;
    Ok(out)
}

pub fn register(table: &mut MethodTable, board: &Board) {
    let b = board.clone();
    table.add(
        method(
            "import.csv",
            "Bring a tracker's CSV export onto the board: Linear's, Jira's, or any file with \
             a title column. Keys such as ENG-12 keep their numbers; people come by email or \
             name, with labels, statuses, estimates, due dates and parents. Running it again \
             makes nothing new. --dry-run reads the file and changes nothing.",
            move |ctx: &Ctx<'_>, p: CsvParams| import(&b, ctx, &p),
        )
        .positional(&["file"])
        .paths(&["file"])
        .cli_fills(&["project"]),
    );
}
