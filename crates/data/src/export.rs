//! Streaming export writers (CSV / JSON / SQL INSERTs). Rows are written as
//! they arrive from the server, so memory stays flat for any table size.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use serde_json::Value;

use crate::cell::{csv_field, csv_text, row_object};
use crate::ident::{quote_ident, render_literal, Dialect};
use crate::model::ExportFormat;

pub struct ExportWriter {
    w: BufWriter<File>,
    format: ExportFormat,
    dialect: Dialect,
    /// qualified, quoted table name (SQL format)
    table_sql: String,
    columns: Vec<String>,
    cols_sql: String,
    rows: u64,
}

fn io(e: std::io::Error) -> String {
    format!("Could not write the export file: {e}")
}

impl ExportWriter {
    pub fn create(path: &Path, format: ExportFormat, dialect: Dialect, table_sql: String) -> Result<Self, String> {
        let f = File::create(path).map_err(io)?;
        Ok(Self {
            w: BufWriter::with_capacity(256 * 1024, f),
            format,
            dialect,
            table_sql,
            columns: vec![],
            cols_sql: String::new(),
            rows: 0,
        })
    }

    pub fn begin(&mut self, columns: Vec<String>) -> Result<(), String> {
        self.cols_sql = columns.iter().map(|c| quote_ident(self.dialect, c)).collect::<Vec<_>>().join(", ");
        match self.format {
            ExportFormat::Csv => {
                // BOM so Excel opens UTF-8 correctly
                self.w.write_all("\u{feff}".as_bytes()).map_err(io)?;
                let header: Vec<String> = columns.iter().map(|c| csv_field(c)).collect();
                self.w.write_all(header.join(",").as_bytes()).map_err(io)?;
                self.w.write_all(b"\r\n").map_err(io)?;
            }
            ExportFormat::Json => self.w.write_all(b"[").map_err(io)?,
            ExportFormat::Sql => {
                // a table name may contain a line break: inside this `--` comment it
                // would end the comment and the rest would run when the dump is imported
                let name: String = self.table_sql.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
                let head = format!("-- Exported by DevFlow Manager from {name} on {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
                self.w.write_all(head.as_bytes()).map_err(io)?;
            }
        }
        self.columns = columns;
        Ok(())
    }

    pub fn row(&mut self, row: &[Value]) -> Result<(), String> {
        match self.format {
            ExportFormat::Csv => {
                let fields: Vec<String> = row.iter().map(|v| csv_field(&csv_text(v))).collect();
                self.w.write_all(fields.join(",").as_bytes()).map_err(io)?;
                self.w.write_all(b"\r\n").map_err(io)?;
            }
            ExportFormat::Json => {
                if self.rows > 0 {
                    self.w.write_all(b",").map_err(io)?;
                }
                self.w.write_all(b"\n  ").map_err(io)?;
                let obj = Value::Object(row_object(&self.columns, row));
                serde_json::to_writer(&mut self.w, &obj).map_err(|e| format!("Could not write the export file: {e}"))?;
            }
            ExportFormat::Sql => {
                let vals: Vec<String> = row.iter().map(|v| render_literal(self.dialect, v)).collect();
                let line = format!("INSERT INTO {} ({}) VALUES ({});\n", self.table_sql, self.cols_sql, vals.join(", "));
                self.w.write_all(line.as_bytes()).map_err(io)?;
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// JSON format only: start an array of free-form documents (MongoDB).
    pub fn begin_raw_json(&mut self) -> Result<(), String> {
        self.w.write_all(b"[").map_err(io)
    }

    /// JSON format only: append one document to the array.
    pub fn raw_json(&mut self, v: &Value) -> Result<(), String> {
        if self.rows > 0 {
            self.w.write_all(b",").map_err(io)?;
        }
        self.w.write_all(b"
  ").map_err(io)?;
        serde_json::to_writer(&mut self.w, v).map_err(|e| format!("Could not write the export file: {e}"))?;
        self.rows += 1;
        Ok(())
    }

    pub fn format(&self) -> ExportFormat {
        self.format
    }

    pub fn finish(mut self) -> Result<u64, String> {
        if self.format == ExportFormat::Json {
            self.w.write_all(if self.rows > 0 { b"\n]\n" } else { b"]\n" }).map_err(io)?;
        }
        self.w.flush().map_err(io)?;
        Ok(self.rows)
    }
}

/// `users.csv`-style default file name (no path separators / reserved chars).
pub fn default_file_name(object: &str, format: ExportFormat) -> String {
    let safe: String = object
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let safe = if safe.trim_matches('_').is_empty() { "export".to_string() } else { safe };
    format!("{safe}.{}", format.ext())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("devflow-export-{}-{name}", std::process::id()))
    }

    #[test]
    fn writes_all_formats() {
        let rows = vec![
            vec![json!(1), json!("a,b"), json!(null), json!({"$type":"number","value":"12.50"})],
            vec![json!(2), json!("say \"hi\""), json!(true), json!({"$type":"binary","value":"0x00ff"})],
        ];
        let cols: Vec<String> = ["id", "name", "flag", "amount"].iter().map(|s| s.to_string()).collect();
        for fmt in [ExportFormat::Csv, ExportFormat::Json, ExportFormat::Sql] {
            let p = tmp(fmt.ext());
            let mut w = ExportWriter::create(&p, fmt, Dialect::Pg, "\"public\".\"t\"".into()).unwrap();
            w.begin(cols.clone()).unwrap();
            for r in &rows {
                w.row(r).unwrap();
            }
            assert_eq!(w.finish().unwrap(), 2);
            let text = std::fs::read_to_string(&p).unwrap();
            match fmt {
                ExportFormat::Csv => {
                    assert!(text.starts_with('\u{feff}'));
                    assert!(text.contains("id,name,flag,amount\r\n"));
                    assert!(text.contains("1,\"a,b\",,12.50\r\n"));
                    assert!(text.contains("2,\"say \"\"hi\"\"\",true,0x00ff\r\n"));
                }
                ExportFormat::Json => {
                    let v: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(v[0]["name"], json!("a,b"));
                    assert_eq!(v[0]["amount"], json!("12.50"));
                    assert_eq!(v[1]["flag"], json!(true));
                }
                ExportFormat::Sql => {
                    assert!(text.contains("INSERT INTO \"public\".\"t\" (\"id\", \"name\", \"flag\", \"amount\") VALUES (1, 'a,b', NULL, 12.50);"));
                    assert!(text.contains("VALUES (2, 'say \"hi\"', TRUE, decode('00ff', 'hex'));"));
                }
            }
            let _ = std::fs::remove_file(&p);
        }
        // empty JSON export is valid JSON
        let p = tmp("empty.json");
        let mut w = ExportWriter::create(&p, ExportFormat::Json, Dialect::Lite, "\"t\"".into()).unwrap();
        w.begin(vec!["a".into()]).unwrap();
        assert_eq!(w.finish().unwrap(), 0);
        assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).unwrap(), json!([]));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn sql_header_cannot_smuggle_statements() {
        let p = tmp("evil.sql");
        let table = crate::ident::quote_ident(Dialect::Pg, "t\nDROP TABLE users; --");
        let mut w = ExportWriter::create(&p, ExportFormat::Sql, Dialect::Pg, table).unwrap();
        w.begin(vec!["a".into()]).unwrap();
        w.row(&[json!(1)]).unwrap();
        w.finish().unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        let first = text.lines().next().unwrap();
        assert!(first.starts_with("-- Exported by DevFlow Manager from \"t DROP TABLE users; --\""), "{first}");
        // importing the dump runs the INSERT only (its quoted identifier may keep the newline)
        let stmts = crate::sqltext::split_statements(&text, Dialect::Pg);
        assert_eq!(stmts.len(), 1, "{stmts:?}");
        assert!(stmts[0].text.contains("INSERT INTO"));
        assert!(crate::sqltext::destructive_reason(&stmts[0].text, Dialect::Pg).is_none());
    }

    #[test]
    fn file_names() {
        assert_eq!(default_file_name("users", ExportFormat::Csv), "users.csv");
        assert_eq!(default_file_name("a/b:c", ExportFormat::Json), "a_b_c.json");
        assert_eq!(default_file_name("///", ExportFormat::Sql), "export.sql");
    }
}
