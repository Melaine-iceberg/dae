//! Structured data preview parsers: CSV/TSV tables and JSON/YAML collapsible trees.

use serde::Serialize;

const MAX_TABLE_ROWS: usize = 200;
const MAX_TABLE_COLS: usize = 50;
const MAX_CELL_CHARS: usize = 200;
const MAX_TREE_NODES: usize = 1_500;
const MAX_VALUE_PREVIEW_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabularPreview {
    pub delimiter: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeNode {
    pub id: usize,
    pub parent_id: i64,
    pub depth: usize,
    pub key: String,
    /// One of `"object"`, `"array"`, `"string"`, `"number"`, `"boolean"`, `"null"`.
    pub value_type: &'static str,
    pub preview: String,
    pub has_children: bool,
    pub child_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreePreview {
    pub format: String,
    pub nodes: Vec<TreeNode>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredPreview {
    Table(TabularPreview),
    Tree(TreePreview),
}

impl StructuredPreview {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Table(_) => "table",
            Self::Tree(_) => "tree",
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::Table(table) => serde_json::to_string(table).unwrap_or_default(),
            Self::Tree(tree) => serde_json::to_string(tree).unwrap_or_default(),
        }
    }
}

fn extension_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn parse_structured(name: &str, text: &str) -> Option<StructuredPreview> {
    let ext = extension_of(name);
    match ext.as_str() {
        "csv" => parse_tabular(text, None).map(StructuredPreview::Table),
        "tsv" => parse_tabular(text, Some('\t')).map(StructuredPreview::Table),
        "json" => parse_json_tree(text, "json", false).map(StructuredPreview::Tree),
        "jsonc" => parse_json_tree(text, "jsonc", true).map(StructuredPreview::Tree),
        "yaml" | "yml" => parse_yaml_tree(text).map(StructuredPreview::Tree),
        _ => None,
    }
}

fn clip_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

// ---------------------------------------------------------------------------
// CSV / TSV
// ---------------------------------------------------------------------------

fn detect_delimiter(text: &str) -> char {
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let mut in_quotes = false;
    let mut commas = 0usize;
    let mut semis = 0usize;
    let mut tabs = 0usize;
    for ch in first_line.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => commas += 1,
            ';' if !in_quotes => semis += 1,
            '\t' if !in_quotes => tabs += 1,
            _ => {}
        }
    }
    if tabs > commas && tabs > semis {
        '\t'
    } else if semis > commas {
        ';'
    } else {
        ','
    }
}

fn parse_tabular(text: &str, forced_delim: Option<char>) -> Option<TabularPreview> {
    if text.trim().is_empty() {
        return None;
    }
    let delim = forced_delim.unwrap_or_else(|| detect_delimiter(text));
    let mut all_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_field = String::new();
    let mut in_quotes = false;
    let mut truncated = false;
    let mut total_data_rows = 0usize;

    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_field.push(ch);
            }
            continue;
        }
        if ch == '"' && cur_field.is_empty() {
            in_quotes = true;
        } else if ch == delim {
            if cur_row.len() < MAX_TABLE_COLS {
                cur_row.push(clip_str(&cur_field, MAX_CELL_CHARS));
            } else {
                truncated = true;
            }
            cur_field.clear();
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if cur_row.len() < MAX_TABLE_COLS {
                cur_row.push(clip_str(&cur_field, MAX_CELL_CHARS));
            } else {
                truncated = true;
            }
            cur_field.clear();
            let is_empty_line = cur_row.len() == 1 && cur_row[0].is_empty();
            if !is_empty_line {
                if all_rows.is_empty() {
                    all_rows.push(std::mem::take(&mut cur_row));
                } else {
                    total_data_rows += 1;
                    if all_rows.len() <= MAX_TABLE_ROWS {
                        all_rows.push(std::mem::take(&mut cur_row));
                    } else {
                        truncated = true;
                        cur_row.clear();
                    }
                }
            } else {
                cur_row.clear();
            }
        } else {
            cur_field.push(ch);
        }
    }

    if !cur_field.is_empty() || !cur_row.is_empty() {
        if cur_row.len() < MAX_TABLE_COLS {
            cur_row.push(clip_str(&cur_field, MAX_CELL_CHARS));
        } else {
            truncated = true;
        }
        if all_rows.is_empty() {
            all_rows.push(cur_row);
        } else {
            total_data_rows += 1;
            if all_rows.len() <= MAX_TABLE_ROWS {
                all_rows.push(cur_row);
            } else {
                truncated = true;
            }
        }
    }

    if all_rows.is_empty() {
        return None;
    }
    let headers = all_rows.remove(0);
    let col_count = headers.len().max(1);
    let rows = all_rows
        .into_iter()
        .map(|mut r| {
            r.resize(col_count, String::new());
            r
        })
        .collect();

    Some(TabularPreview {
        delimiter: delim.to_string(),
        headers,
        rows,
        total_rows: total_data_rows,
        truncated,
    })
}

// ---------------------------------------------------------------------------
// JSON / JSONC tree
// ---------------------------------------------------------------------------

fn strip_jsonc_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if ch == '/' && chars.peek() == Some(&'/') {
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_json_tree(text: &str, format: &str, strip_comments: bool) -> Option<TreePreview> {
    let cleaned;
    let src = if strip_comments {
        cleaned = strip_jsonc_comments(text);
        cleaned.as_str()
    } else {
        text
    };
    let value: serde_json::Value = serde_json::from_str(src.trim()).ok()?;
    Some(flatten_value_tree(&value, format))
}

fn flatten_value_tree(root: &serde_json::Value, format: &str) -> TreePreview {
    let mut nodes = Vec::new();
    let mut truncated = false;
    push_tree_node(root, "root".to_owned(), -1, 0, &mut nodes, &mut truncated);
    TreePreview {
        format: format.to_owned(),
        nodes,
        truncated,
    }
}

fn push_tree_node(
    value: &serde_json::Value,
    key: String,
    parent_id: i64,
    depth: usize,
    nodes: &mut Vec<TreeNode>,
    truncated: &mut bool,
) {
    if nodes.len() >= MAX_TREE_NODES {
        *truncated = true;
        return;
    }
    let id = nodes.len();
    let (value_type, preview, has_children, child_count) = match value {
        serde_json::Value::Object(map) => (
            "object",
            format!("{{{} keys}}", map.len()),
            !map.is_empty(),
            map.len(),
        ),
        serde_json::Value::Array(arr) => (
            "array",
            format!("[{} items]", arr.len()),
            !arr.is_empty(),
            arr.len(),
        ),
        serde_json::Value::String(s) => (
            "string",
            format!("\"{}\"", clip_str(s, MAX_VALUE_PREVIEW_CHARS)),
            false,
            0,
        ),
        serde_json::Value::Number(n) => ("number", n.to_string(), false, 0),
        serde_json::Value::Bool(b) => ("boolean", b.to_string(), false, 0),
        serde_json::Value::Null => ("null", "null".to_owned(), false, 0),
    };

    nodes.push(TreeNode {
        id,
        parent_id,
        depth,
        key,
        value_type,
        preview,
        has_children,
        child_count,
    });

    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if *truncated {
                    return;
                }
                push_tree_node(v, k.clone(), id as i64, depth + 1, nodes, truncated);
            }
        }
        serde_json::Value::Array(arr) => {
            for (idx, v) in arr.iter().enumerate() {
                if *truncated {
                    return;
                }
                push_tree_node(v, format!("[{idx}]"), id as i64, depth + 1, nodes, truncated);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// YAML subset parser -> serde_json::Value -> TreePreview
// ---------------------------------------------------------------------------

struct YamlLine<'a> {
    indent: usize,
    text: &'a str,
}

fn parse_yaml_tree(text: &str) -> Option<TreePreview> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = raw.bytes().take_while(|b| *b == b' ').count();
        lines.push(YamlLine {
            indent,
            text: &raw[indent..],
        });
    }
    if lines.is_empty() {
        return None;
    }
    let mut pos = 0usize;
    let value = parse_yaml_block(&lines, &mut pos, lines[0].indent)?;
    Some(flatten_value_tree(&value, "yaml"))
}

fn strip_yaml_comment(s: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' if i == 0 || bytes[i - 1].is_ascii_whitespace() => {
                    return s[..i].trim_end();
                }
                _ => {}
            }
        }
    }
    s.trim_end()
}

fn parse_yaml_block(
    lines: &[YamlLine<'_>],
    pos: &mut usize,
    min_indent: usize,
) -> Option<serde_json::Value> {
    if *pos >= lines.len() || lines[*pos].indent < min_indent {
        return Some(serde_json::Value::Null);
    }
    let first = strip_yaml_comment(lines[*pos].text);
    if first == "-" || first.starts_with("- ") {
        parse_yaml_seq(lines, pos, lines[*pos].indent)
    } else if split_yaml_mapping(first).is_some() {
        parse_yaml_map(lines, pos, lines[*pos].indent)
    } else {
        *pos += 1;
        Some(parse_yaml_scalar(first))
    }
}

fn split_yaml_mapping(line: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b':' if i + 1 == bytes.len() || bytes[i + 1] == b' ' => {
                    let key = line[..i].trim();
                    if key.is_empty() {
                        return None;
                    }
                    let val = line[i + 1..].trim();
                    return Some((key, val));
                }
                _ => {}
            }
        }
    }
    None
}

fn collect_block_scalar(lines: &[YamlLine<'_>], pos: &mut usize, parent_indent: usize, fold: bool) -> String {
    let mut parts = Vec::new();
    while *pos < lines.len() && lines[*pos].indent > parent_indent {
        parts.push(lines[*pos].text.trim_end());
        *pos += 1;
    }
    if fold {
        parts.join(" ")
    } else {
        parts.join("\n")
    }
}

fn parse_yaml_seq(
    lines: &[YamlLine<'_>],
    pos: &mut usize,
    seq_indent: usize,
) -> Option<serde_json::Value> {
    let mut items = Vec::new();
    while *pos < lines.len() && lines[*pos].indent == seq_indent {
        let stripped = strip_yaml_comment(lines[*pos].text);
        let rest = if stripped == "-" {
            ""
        } else if let Some(r) = stripped.strip_prefix("- ") {
            r.trim()
        } else {
            break;
        };
        *pos += 1;
        if rest.is_empty() {
            if *pos < lines.len() && lines[*pos].indent > seq_indent {
                let child = parse_yaml_block(lines, pos, lines[*pos].indent)?;
                items.push(child);
            } else {
                items.push(serde_json::Value::Null);
            }
        } else if rest == "|" || rest == "|-" || rest == ">" || rest == ">-" {
            let fold = rest.starts_with('>');
            items.push(serde_json::Value::String(collect_block_scalar(
                lines,
                pos,
                seq_indent,
                fold,
            )));
        } else if let Some((k, v)) = split_yaml_mapping(rest) {
            let mut map = serde_json::Map::new();
            let first_val = if v.is_empty() {
                if *pos < lines.len() && lines[*pos].indent > seq_indent {
                    parse_yaml_block(lines, pos, lines[*pos].indent)?
                } else {
                    serde_json::Value::Null
                }
            } else {
                parse_yaml_scalar(v)
            };
            map.insert(unquote(k), first_val);
            while *pos < lines.len() && lines[*pos].indent > seq_indent {
                let sub = strip_yaml_comment(lines[*pos].text);
                let Some((sk, sv)) = split_yaml_mapping(sub) else {
                    break;
                };
                let sub_indent = lines[*pos].indent;
                *pos += 1;
                let s_val = if sv.is_empty() {
                    if *pos < lines.len() && lines[*pos].indent > sub_indent {
                        parse_yaml_block(lines, pos, lines[*pos].indent)?
                    } else {
                        serde_json::Value::Null
                    }
                } else {
                    parse_yaml_scalar(sv)
                };
                map.insert(unquote(sk), s_val);
            }
            items.push(serde_json::Value::Object(map));
        } else {
            items.push(parse_yaml_scalar(rest));
        }
    }
    Some(serde_json::Value::Array(items))
}

fn parse_yaml_map(
    lines: &[YamlLine<'_>],
    pos: &mut usize,
    map_indent: usize,
) -> Option<serde_json::Value> {
    let mut map = serde_json::Map::new();
    while *pos < lines.len() && lines[*pos].indent == map_indent {
        let stripped = strip_yaml_comment(lines[*pos].text);
        let Some((key, val)) = split_yaml_mapping(stripped) else {
            return None;
        };
        *pos += 1;
        let parsed = if val.is_empty() {
            if *pos < lines.len() && lines[*pos].indent > map_indent {
                parse_yaml_block(lines, pos, lines[*pos].indent)?
            } else if *pos < lines.len()
                && lines[*pos].indent == map_indent
                && (strip_yaml_comment(lines[*pos].text) == "-"
                    || strip_yaml_comment(lines[*pos].text).starts_with("- "))
            {
                parse_yaml_seq(lines, pos, map_indent)?
            } else {
                serde_json::Value::Null
            }
        } else if val == "|" || val == "|-" || val == ">" || val == ">-" {
            let fold = val.starts_with('>');
            serde_json::Value::String(collect_block_scalar(lines, pos, map_indent, fold))
        } else {
            parse_yaml_scalar(val)
        };
        map.insert(unquote(key), parsed);
    }
    Some(serde_json::Value::Object(map))
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_owned()
    } else {
        t.to_owned()
    }
}

fn parse_yaml_scalar(raw: &str) -> serde_json::Value {
    let t = raw.trim();
    if t.is_empty() || t == "null" || t == "~" || t == "Null" || t == "NULL" {
        return serde_json::Value::Null;
    }
    if t == "true" || t == "True" || t == "TRUE" {
        return serde_json::Value::Bool(true);
    }
    if t == "false" || t == "False" || t == "FALSE" {
        return serde_json::Value::Bool(false);
    }
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        return serde_json::Value::String(unquote(t));
    }
    if t.starts_with('[') && t.ends_with(']') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(t) {
            return val;
        }
        let inner = t[1..t.len() - 1].trim();
        if inner.is_empty() {
            return serde_json::Value::Array(Vec::new());
        }
        return serde_json::Value::Array(
            inner
                .split(',')
                .map(|part| parse_yaml_scalar(part.trim()))
                .collect(),
        );
    }
    if t.starts_with('{') && t.ends_with('}') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(t) {
            return val;
        }
        let inner = t[1..t.len() - 1].trim();
        let mut map = serde_json::Map::new();
        for part in inner.split(',') {
            if let Some((k, v)) = split_yaml_mapping(part.trim()) {
                map.insert(unquote(k), parse_yaml_scalar(v));
            }
        }
        if !map.is_empty() {
            return serde_json::Value::Object(map);
        }
    }
    if let Ok(n) = t.parse::<i64>() {
        return serde_json::Value::Number(n.into());
    }
    if let Ok(f) = t.parse::<f64>()
        && let Some(num) = serde_json::Number::from_f64(f)
    {
        return serde_json::Value::Number(num);
    }
    serde_json::Value::String(t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_csv_and_tsv() {
        let csv = "name,note,score\n\"Alice, Jr.\",\"says \"\"hi\"\"\",98\nBob,\"line1\nline2\",75\n";
        let Some(StructuredPreview::Table(table)) = parse_structured("data.csv", csv) else {
            panic!("expected csv table");
        };
        assert_eq!(table.delimiter, ",");
        assert_eq!(table.headers, vec!["name", "note", "score"]);
        assert_eq!(table.total_rows, 2);
        assert_eq!(table.rows[0], vec!["Alice, Jr.", "says \"hi\"", "98"]);
        assert_eq!(table.rows[1], vec!["Bob", "line1\nline2", "75"]);

        let tsv = "a\tb\n1\t2\n";
        let Some(StructuredPreview::Table(t)) = parse_structured("data.tsv", tsv) else {
            panic!("expected tsv table");
        };
        assert_eq!(t.delimiter, "\t");
        assert_eq!(t.rows[0], vec!["1", "2"]);
    }

    #[test]
    fn parses_json_and_jsonc_trees() {
        let jsonc = r#"{
            // comment
            "name": "dae",
            /* block */ "items": [1, true, null]
        }"#;
        let Some(StructuredPreview::Tree(tree)) = parse_structured("cfg.jsonc", jsonc) else {
            panic!("expected jsonc tree");
        };
        assert_eq!(tree.format, "jsonc");
        assert_eq!(tree.nodes[0].value_type, "object");
        assert!(tree.nodes.iter().any(|n| n.key == "name" && n.preview == "\"dae\""));
        assert!(tree.nodes.iter().any(|n| n.key == "items" && n.child_count == 3));
        assert!(parse_structured("broken.json", "{nope").is_none());
    }

    #[test]
    fn parses_yaml_maps_lists_and_block_scalars() {
        let yaml = r#"
# config
service: dae
port: 8080
tls: true
tags: [fast, qt]
notes: |
  first line
  second line
servers:
  - host: a.local
    port: 22
  - host: b.local
"#;
        let Some(StructuredPreview::Tree(tree)) = parse_structured("app.yaml", yaml) else {
            panic!("expected yaml tree");
        };
        assert_eq!(tree.format, "yaml");
        assert!(tree.nodes.iter().any(|n| n.key == "service" && n.preview == "\"dae\""));
        assert!(tree.nodes.iter().any(|n| n.key == "port" && n.value_type == "number" && n.preview == "8080"));
        assert!(tree.nodes.iter().any(|n| n.key == "tls" && n.value_type == "boolean"));
        assert!(tree.nodes.iter().any(|n| n.key == "tags" && n.child_count == 2));
        assert!(tree.nodes.iter().any(|n| n.key == "notes" && n.preview.contains("first line")));
        assert!(tree.nodes.iter().any(|n| n.key == "servers" && n.child_count == 2));
        assert!(tree.nodes.iter().any(|n| n.key == "host" && n.preview == "\"b.local\""));
    }
}
