//! `docs_extract_fields` and `docs_rename_apply`: read the date, total and counterparty of the
//! invoices and receipts in a folder, and copy them under names built from those fields with an
//! index. The engine reads, names and copies ([`pdfcraft_engine::filing`]); these tools check
//! the arguments, hold the paths to the root and report.

use std::path::{Component, Path};

use pdfcraft_engine::filing::{self, ApplyOptions, ExtractOptions, Fields, Row, RowStatus};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError, failed};

/// A path below the folder, written with `/`.
fn relative_text(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

fn fields_json(f: &Fields, template: &str, source: &Path) -> Value {
    let row = Row { source: source.to_path_buf(), date: f.date, counterparty: f.counterparty.clone().unwrap_or_default(), amount: f.amount };
    json!({
        "date": f.date.map(|d| d.format("%Y-%m-%d").to_string()),
        "date_text": (!f.date_text.is_empty()).then_some(&f.date_text),
        "amount": f.amount,
        "amount_text": (!f.amount_text.is_empty()).then_some(&f.amount_text),
        "counterparty": f.counterparty,
        "counterparty_from": f.counterparty_from.map(|c| c.id()),
        "proposed_name": filing::preview_name(template, &row).ok(),
        "notes": f.notes,
    })
}

impl Automation {
    /// A list of names given as an array of strings, as the engine takes it.
    fn filing_names(a: &Args, key: &str) -> Result<Vec<String>> {
        match a.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(_) => Ok(filing::name_list(&a.strs(key)?.join("\n"))),
        }
    }

    fn filing_template(a: &Args) -> Result<String> {
        let template = a.opt_str("template")?.unwrap_or(filing::DEFAULT_TEMPLATE).to_string();
        filing::check_template(&template).map_err(ToolError::InvalidArgs)?;
        Ok(template)
    }

    /// `docs_extract_fields {folder, recursive?, companies?, own_names?, template?, max_files?}`.
    pub(crate) fn docs_extract_fields(&mut self, a: &Args) -> Result<Value> {
        let folder_arg = a.str("folder")?;
        let folder = self.resolve(folder_arg, false)?;
        if !folder.is_dir() {
            return Err(failed(format!("{folder_arg} is not a folder")));
        }
        let recursive = a.opt_bool("recursive")?.unwrap_or(false);
        let max_files = match a.opt_int("max_files")? {
            Some(n) => usize::try_from(n).map_err(|_| Args::wrong("max_files", "1 to 1000"))?.clamp(1, filing::MAX_FILES),
            None => filing::MAX_FILES,
        };
        let template = Self::filing_template(a)?;
        let options = ExtractOptions { companies: Self::filing_names(a, "companies")?, own_names: Self::filing_names(a, "own_names")? };
        let read = filing::extract_folder(&folder, recursive, max_files, &options, |_, _, _| true).map_err(failed)?;
        let mut complete = 0usize;
        let mut unread = 0usize;
        let files: Vec<Value> = read
            .files
            .iter()
            .map(|f| {
                let mut v = match &f.result {
                    Ok(fields) => {
                        if fields.date.is_some() && fields.amount.is_some() && fields.counterparty.is_some() {
                            complete += 1;
                        }
                        fields_json(fields, &template, &f.path)
                    }
                    Err(why) => {
                        unread += 1;
                        json!({ "error": why })
                    }
                };
                v["file"] = json!(relative_text(&f.relative));
                v
            })
            .collect();
        Ok(json!({
            "folder": folder.to_string_lossy(),
            "files": files,
            "count": read.files.len(),
            "complete": complete,
            "unread": unread,
            "template": template,
        }))
    }

    /// `docs_rename_apply {folder, output_dir, rows, template?, index?}`.
    pub(crate) fn docs_rename_apply(&mut self, a: &Args) -> Result<Value> {
        let folder_arg = a.str("folder")?;
        let folder = self.resolve(folder_arg, false)?;
        if !folder.is_dir() {
            return Err(failed(format!("{folder_arg} is not a folder")));
        }
        let output_dir = self.resolve(a.str("output_dir")?, true)?;
        let template = Self::filing_template(a)?;
        let index_name = match a.get("index") {
            None | Some(Value::Null) | Some(Value::Bool(true)) => Some(filing::DEFAULT_INDEX_NAME.to_string()),
            Some(Value::Bool(false)) => None,
            Some(Value::String(s)) => {
                let name = if s.to_lowercase().ends_with(".csv") { s.clone() } else { format!("{s}.csv") };
                Some(name)
            }
            Some(_) => return Err(Args::wrong("index", "a file name (default 索引簿.csv) or false for none")),
        };
        let Some(Value::Array(items)) = a.get("rows") else { return Err(Args::wrong("rows", "an array of {file, date, counterparty, amount}")) };
        if items.is_empty() || items.len() > filing::MAX_FILES {
            return Err(Args::wrong("rows", "1 to 1000 rows"));
        }
        let mut rows = Vec::with_capacity(items.len());
        for (k, item) in items.iter().enumerate() {
            let n = k + 1;
            let file = item
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::InvalidArgs(format!("row {n}: file (a path below folder) is missing")))?;
            let rel = Path::new(file);
            if file.is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
                return Err(ToolError::InvalidArgs(format!("row {n}: file must be a path below folder, without .. or a drive: {file:?}")));
            }
            let source = self.resolve(&format!("{}/{}", folder_arg.trim_end_matches(['/', '\\']), file), false)?;
            let date = match item.get("date") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => Some(
                    filing::parse_date(s)
                        .ok_or_else(|| ToolError::InvalidArgs(format!("row {n}: date {s:?} is not a date (YYYY-MM-DD, or 令和6年5月1日)")))?,
                ),
                Some(_) => return Err(ToolError::InvalidArgs(format!("row {n}: date must be a string (YYYY-MM-DD)"))),
            };
            let amount = match item.get("amount") {
                None | Some(Value::Null) => None,
                Some(Value::Number(v)) => Some(v.as_u64().filter(|v| *v <= filing::MAX_AMOUNT).ok_or_else(|| {
                    ToolError::InvalidArgs(format!("row {n}: amount must be a whole number of yen from 0 to {}", filing::MAX_AMOUNT))
                })?),
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => {
                    Some(filing::parse_amount(s).ok_or_else(|| ToolError::InvalidArgs(format!("row {n}: amount {s:?} is not an amount of yen")))?)
                }
                Some(_) => return Err(ToolError::InvalidArgs(format!("row {n}: amount must be a number"))),
            };
            let counterparty = match item.get("counterparty") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) if s.chars().count() <= filing::MAX_NAME_CHARS => s.clone(),
                Some(Value::String(_)) => {
                    return Err(ToolError::InvalidArgs(format!("row {n}: counterparty is longer than {} characters", filing::MAX_NAME_CHARS)));
                }
                Some(_) => return Err(ToolError::InvalidArgs(format!("row {n}: counterparty must be a string"))),
            };
            rows.push((file.to_string(), Row { source, date, counterparty, amount }));
        }
        let options = ApplyOptions { output_dir: output_dir.clone(), template, index_name };
        let engine_rows: Vec<Row> = rows.iter().map(|(_, r)| r.clone()).collect();
        let report = filing::apply(&engine_rows, &options, |_, _| true).map_err(failed)?;
        let listed: Vec<Value> = report
            .rows
            .iter()
            .zip(rows.iter())
            .map(|(r, (file, _))| match &r.status {
                RowStatus::Copied(path) => json!({ "file": file, "status": "copied", "output": path.to_string_lossy() }),
                RowStatus::Skipped(why) => json!({ "file": file, "status": "skipped", "reason": why }),
                RowStatus::Failed(why) => json!({ "file": file, "status": "failed", "reason": why }),
            })
            .collect();
        Ok(json!({
            "output_dir": output_dir.to_string_lossy(),
            "copied": report.copied,
            "skipped": report.skipped,
            "failed": report.failed,
            "index": report.index.map(|p| p.to_string_lossy().into_owned()),
            "rows": listed,
        }))
    }
}
