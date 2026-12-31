use super::*;

pub(super) fn check_position(content: &str, q: &SourceQuery) -> Result<(), HttpError> {
    let line = content
        .split('\n')
        .nth(q.line as usize)
        .ok_or_else(|| invalid("Invalid source line"))?;
    let mut remaining = q.column as usize;
    for c in line.trim_end_matches('\r').chars() {
        if remaining == 0 {
            return Ok(());
        }
        remaining = remaining
            .checked_sub(c.len_utf16())
            .ok_or_else(|| invalid("Invalid UTF-16 offset"))?;
    }
    if remaining != 0 {
        return Err(invalid("Invalid source column"));
    }
    Ok(())
}

impl Client {
    pub(super) async fn symbols(&mut self, query: SourceQuery) -> io::Result<SourceSymbols> {
        let mut params = json!({"textDocument":{"uri":self.uri},
            "position":{"line":query.line,"character":query.column}});
        let method = match query.kind {
            SymbolKind::Hover => "textDocument/hover",
            SymbolKind::Completion => "textDocument/completion",
            SymbolKind::Definition => "textDocument/definition",
            SymbolKind::References => {
                params["context"] = json!({"includeDeclaration":query.include_declaration});
                "textDocument/references"
            }
        };
        self.send(json!({"id":self.version,"method":method,"params":params}))
            .await?;
        loop {
            let msg = self.next_response().await?;
            if msg["id"] != self.version {
                continue;
            }
            if msg.get("error").is_some() {
                return Err(io::Error::other("clangd symbol request failed"));
            }
            return Ok(decode(&self.project, &query, &msg["result"]));
        }
    }
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok()
}

fn location(project: &Project, v: &Value) -> Option<SymbolLocation> {
    let uri = Url::parse(v["uri"].as_str()?).ok()?;
    if uri.scheme() != "file" || uri.host_str().is_some() {
        return None;
    }
    let file = uri.to_file_path().ok()?;
    let path = file.strip_prefix(&project.mount).ok()?.to_str()?;
    // Never expose system headers, shared build artifacts, or absolute paths.
    // Navigation still goes through the normal authenticated source reader.
    if !source::allowed(path) || (project.database == "shared" && path.starts_with("build/")) {
        return None;
    }
    let r = &v["range"];
    Some(SymbolLocation {
        path: path.to_owned(),
        line: number(&r["start"]["line"])?,
        column: number(&r["start"]["character"])?,
        end_line: number(&r["end"]["line"])?,
        end_column: number(&r["end"]["character"])?,
    })
}

fn completion(line: u32, v: &Value) -> Option<SourceCompletion> {
    let label = v["label"].as_str()?.trim();
    let edit = &v["textEdit"];
    let insert = edit["newText"]
        .as_str()
        .or_else(|| v["insertText"].as_str())
        .unwrap_or(label);
    let (start, end) = if edit.is_object() {
        let r = &edit["range"];
        if number(&r["start"]["line"])? != line || number(&r["end"]["line"])? != line {
            return None;
        }
        (
            Some(number(&r["start"]["character"])?),
            Some(number(&r["end"]["character"])?),
        )
    } else {
        (None, None)
    };
    Some(SourceCompletion {
        snippet: v["insertTextFormat"] == 2,
        label: label.to_owned(),
        insert: insert.to_owned(),
        kind: number(&v["kind"]).unwrap_or(1),
        detail: v["detail"].as_str().unwrap_or_default().to_owned(),
        rank: v["sortText"].as_str().unwrap_or(label).to_owned(),
        start,
        end,
    })
}

fn decode(project: &Project, q: &SourceQuery, result: &Value) -> SourceSymbols {
    let mut response = SourceSymbols {
        hover: None,
        locations: vec![],
        completions: vec![],
        incomplete: false,
    };
    if matches!(q.kind, SymbolKind::Hover) {
        let contents = &result["contents"];
        let parts = contents
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(contents));
        let text = parts
            .iter()
            .take(16)
            .filter_map(|value| value.as_str().or_else(|| value["value"].as_str()))
            .collect::<Vec<_>>()
            .join("\n\n");
        if !text.trim().is_empty() {
            response.hover = Some(text.chars().take(16384).collect());
        }
    } else if matches!(q.kind, SymbolKind::Completion) {
        if let Some(items) = result.as_array().or_else(|| result["items"].as_array()) {
            response.incomplete = result["isIncomplete"] == true || items.len() > 150;
            response.completions = items
                .iter()
                .take(150)
                .filter_map(|v| completion(q.line, v))
                .collect();
        }
    } else {
        let items = result
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(result));
        response.locations = items.iter().filter_map(|v| location(project, v)).collect();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(kind: SymbolKind, column: u32) -> SourceQuery {
        SourceQuery {
            kind,
            line: 1,
            column,
            include_declaration: true,
        }
    }

    #[test]
    fn hover_preserves_markdown_and_handles_empty_results() {
        let project = Project::new(PathBuf::new(), PathBuf::new());
        let q = query(SymbolKind::Hover, 0);
        let result = json!({"contents":{"kind":"markdown","value":"**class** Foo"}});
        assert_eq!(
            decode(&project, &q, &result).hover.as_deref(),
            Some("**class** Foo")
        );
        assert!(decode(&project, &q, &Value::Null).hover.is_none());
    }

    #[test]
    fn offsets_are_utf16_not_bytes_or_codepoints() {
        let content = "first\r\n😀x\r\n";
        for column in [0, 2, 3] {
            assert!(check_position(content, &query(SymbolKind::Completion, column)).is_ok());
        }
        for column in [1, 4] {
            assert!(check_position(content, &query(SymbolKind::Completion, column)).is_err());
        }
    }

    #[test]
    fn maps_symbol_uris_to_worktree_and_hides_external_locations() {
        let project = Project {
            mode: Mode::Dynamic,
            root: "/work".into(),
            mount: "/main".into(),
            database: "shared",
            directory: "/main/build".into(),
        };
        let entry = |uri: &str| json!({"uri":uri,"range":{"start":{"line":2,"character":1},"end":{"line":2,"character":4}}});
        let ok = entry("file:///main/src/with%20spaces.h");
        let locations = decode(
            &project,
            &query(SymbolKind::References, 0),
            &json!([
                ok,
                entry("file:///main/.git/config"),
                entry("file:///main/build/generated.h"),
                entry("file:///main/../outside"),
                entry("file:///main2/src/a"),
                entry("https://example.invalid/main/src/a")
            ]),
        )
        .locations;
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].path, "src/with spaces.h");
        assert_eq!(
            decode(&project, &query(SymbolKind::Definition, 0), &ok).locations[0].column,
            1
        );
    }

    #[test]
    fn completion_preserves_snippets_and_exact_replacement_range() {
        let item = json!({"label":" contains(StringRef)","kind":2,"insertTextFormat":2,
        "textEdit":{"newText":"contains(${1:Str})","range":{
            "start":{"line":1,"character":7},"end":{"line":1,"character":10}
        }}});
        let c = completion(1, &item).unwrap();
        assert_eq!(c.label, "contains(StringRef)");
        assert_eq!(c.insert, "contains(${1:Str})");
        assert!(c.snippet);
        assert_eq!((c.start, c.end), (Some(7), Some(10)));
        assert!(completion(0, &item).is_none());
    }
}
