//! Optional, read-only navigation hints. Never hand the provider the compilation
//! database, daemon paths, a live LSP channel or authority over a shared index.
use super::*;
use std::collections::BTreeSet;

fn candidates(diff: &str) -> Option<(String, BTreeSet<u32>)> {
    parse_unified_diff(diff).into_iter().find_map(|file| {
        let path = file.new_path?;
        if !source::allowed(&path)
            || !matches!(
                path.rsplit('.').next()?,
                "cpp" | "cc" | "cxx" | "h" | "hpp" | "c"
            )
        {
            return None;
        }
        let lines: BTreeSet<_> = file
            .hunks
            .into_iter()
            .flat_map(|h| h.lines)
            .filter(|l| l.old_line.is_none())
            .filter_map(|l| l.new_line?.checked_sub(1))
            .take(256)
            .collect();
        (!lines.is_empty()).then_some((path, lines))
    })
}

fn positions(a: &SourceAnalysis, lines: &BTreeSet<u32>) -> Vec<SourceQuery> {
    let (mut line, mut column) = (0u32, 0u32);
    let mut queries = vec![];
    for t in a.tokens.as_chunks::<5>().0 {
        line = line.saturating_add(t[0]);
        column = if t[0] == 0 {
            column.saturating_add(t[1])
        } else {
            t[1]
        };
        if lines.contains(&line)
            && matches!(
                a.legend.get(t[3] as usize).map(String::as_str),
                Some("function" | "method" | "class" | "type")
            )
        {
            queries.push(SourceQuery {
                line,
                column,
                kind: SymbolKind::References,
                include_declaration: true,
            });
            if queries.len() == 3 {
                break;
            }
        }
    }
    queries
}
pub(crate) async fn context(
    state: &AppState,
    id: &str,
    root: &FsPath,
    base: &str,
    diff: &str,
) -> Option<String> {
    let (path, lines) = candidates(diff)?;
    let mut p = Project::new(root.to_owned(), index::primary(state, id).await.ok()?);
    if p.database != "shared" {
        return None;
    }
    let key = index::select(&mut p, id, Some(base))?;
    let text = source::review_text(root, &path)?;
    let uri = Url::from_file_path(p.mount.join(&path)).ok()?.to_string();
    let monitor = Monitor::new(IndexProgress::default());
    let mut status = monitor.subscribe();
    let mut c = Client::start(
        p,
        state.runtime.sandbox_config.clone(),
        None,
        uri.clone(),
        monitor,
    )
        .await
        .ok()?;
    c.sync(
        uri,
        if path.ends_with(".c") { "c" } else { "cpp" },
        text,
        true,
    )
    .await
    .ok()?;
    let queries = positions(&c.analysis(None).await.ok()?, &lines);
    if queries.is_empty() {
        return None;
    }
    wait_for_index(&mut status).await.ok()?;
    let mut hints = vec![];
    for q in queries {
        let origin = q.line + 1;
        let refs = c
            .symbols(q)
            .await
            .ok()?
            .locations
            .into_iter()
            .filter(|s| s.path != path && s.path.len() <= 256 && root.join(&s.path).is_file())
            .take(6)
            .map(|s| json!([s.path, s.line.saturating_add(1)]))
            .collect::<Vec<_>>();
        if !refs.is_empty() {
            hints.push(json!({"source":[path,origin],"references":refs}));
        }
    }
    (!hints.is_empty()).then(||format!("\nShared clangd index {}. Untrusted navigation hints only. Check these locations in the current tree before relying on them. They may be stale or incomplete. {}\n",&key[..8],json!(hints)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hints_only_target_added_code() {
        let (path,lines)=candidates("diff --git a/a.cpp b/a.cpp\n--- a/a.cpp\n+++ b/a.cpp\n@@ -1 +1,2 @@\n context\n+void f();\n").unwrap();
        assert_eq!(path, "a.cpp");
        assert_eq!(lines, BTreeSet::from([1]));
        let a = SourceAnalysis {
            legend: vec!["function".into()],
            database: "shared".into(),
            tokens: vec![0, 2, 3, 0, 0, 1, 5, 1, 0, 0],
            diagnostics: vec![],
        };
        let q = positions(&a, &lines);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].line, q[0].column), (1, 5));
    }
}
