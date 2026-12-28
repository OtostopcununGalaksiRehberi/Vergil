//! Universal progress resolver across BMAD, `.vergil/state.json`, and Markdown checklists.
//!
//! Strict priority order:
//! 1. BMAD (`"bmad"`) when `BmadInfo.total > 0`
//! 2. `.vergil/state.json` (`"state_json"`) when `total > 0`
//! 3. Markdown checklists (`"markdown"`): `TASKS.md`, `TODO.md`, `PLAN.md` in root then `docs/`
//! 4. `None` (never emits `0/0`)

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use super::passive::read_vergil_state_json;
use super::projects::{
    first_truthy_json, is_within_root, json_value_to_string, read_text_utf8_sig_lossy, BmadInfo,
};

const MARKDOWN_CANDIDATE_PATHS: &[&str] = &[
    "TASKS.md",
    "TODO.md",
    "PLAN.md",
    "docs/TASKS.md",
    "docs/TODO.md",
    "docs/PLAN.md",
];

const ACTIVE_ITEM_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgressInfo {
    pub source: String,
    pub done: usize,
    pub total: usize,
    pub label: String,
    pub active_item: Option<String>,
}

impl ProgressInfo {
    pub fn new(source: &str, done: usize, total: usize, active_item: Option<String>) -> Self {
        let cleaned_item = active_item.and_then(|s| normalize_active_item(&s));
        Self {
            source: source.to_string(),
            done,
            total,
            label: format!("{done}/{total}"),
            active_item: cleaned_item,
        }
    }
}

fn normalize_active_item(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() > ACTIVE_ITEM_MAX_CHARS {
        let prefix: String = collapsed.chars().take(ACTIVE_ITEM_MAX_CHARS - 3).collect();
        Some(format!("{prefix}..."))
    } else {
        Some(collapsed)
    }
}

fn json_usize(val: Option<&JsonValue>) -> Option<usize> {
    match val? {
        JsonValue::Number(n) => n.as_u64().and_then(|u| usize::try_from(u).ok()),
        _ => None,
    }
}

fn resolve_from_state_json(state_map: &JsonMap<String, JsonValue>) -> Option<ProgressInfo> {
    let fallback_active = first_truthy_json(
        state_map,
        &["active_item", "active_story", "active_task", "task"],
    )
    .map(json_value_to_string);

    if let Some(JsonValue::Object(prog)) = state_map.get("progress") {
        let total = json_usize(prog.get("total")).unwrap_or(0);
        if total > 0 {
            let done = json_usize(prog.get("done"))
                .or_else(|| json_usize(prog.get("completed")))
                .unwrap_or(0);
            let active_item = first_truthy_json(prog, &["active_item", "active_task", "task"])
                .map(json_value_to_string)
                .or(fallback_active);
            return Some(ProgressInfo::new("state_json", done, total, active_item));
        }
    }

    let tasks_total = json_usize(state_map.get("tasks_total")).unwrap_or(0);
    if tasks_total > 0 {
        let tasks_done = json_usize(state_map.get("tasks_done")).unwrap_or(0);
        return Some(ProgressInfo::new(
            "state_json",
            tasks_done,
            tasks_total,
            fallback_active,
        ));
    }

    None
}

/// Parse a Markdown checklist string into `ProgressInfo` (`source = "markdown"`).
/// Counts `- [x]` / `* [x]` (case-insensitive `x`) as done and `- [ ]` / `* [ ]` as pending.
/// Returns `None` when no valid checklist items exist (`total == 0`).
pub fn parse_markdown_checklist(content: &str) -> Option<ProgressInfo> {
    let mut done = 0usize;
    let mut pending = 0usize;
    let mut first_pending: Option<String> = None;
    let mut in_code_fence = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence {
            continue;
        }

        let Some(after_bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        else {
            continue;
        };

        let rest = after_bullet.trim_start();
        if let Some(item_text) = rest
            .strip_prefix("[x]")
            .or_else(|| rest.strip_prefix("[X]"))
        {
            if item_text.is_empty() || item_text.starts_with(char::is_whitespace) {
                done += 1;
            }
        } else if let Some(item_text) = rest.strip_prefix("[ ]") {
            if item_text.is_empty() || item_text.starts_with(char::is_whitespace) {
                pending += 1;
                if first_pending.is_none() {
                    first_pending = normalize_active_item(item_text);
                }
            }
        }
    }

    let total = done + pending;
    if total == 0 {
        return None;
    }

    Some(ProgressInfo::new("markdown", done, total, first_pending))
}

fn resolve_from_markdown(project_dir: &Path) -> Option<ProgressInfo> {
    for rel in MARKDOWN_CANDIDATE_PATHS {
        let candidate = project_dir.join(rel);
        if !candidate.is_file() || !is_within_root(&candidate, project_dir) {
            continue;
        }
        let Ok(content) = read_text_utf8_sig_lossy(&candidate) else {
            continue;
        };
        if let Some(progress) = parse_markdown_checklist(&content) {
            return Some(progress);
        }
    }
    None
}

/// Resolve universal progress for `project_dir` in strict priority order:
/// 1) BMAD (`total > 0`), 2) `.vergil/state.json` (`total > 0`), 3) Markdown checklist (`total > 0`), 4) `None`.
pub fn resolve_progress(
    project_dir: &Path,
    bmad: Option<&BmadInfo>,
    active_story: Option<&str>,
) -> Option<ProgressInfo> {
    if let Some(bmad_info) = bmad {
        if bmad_info.total > 0 {
            let active_item = active_story
                .and_then(normalize_active_item)
                .or_else(|| bmad_info.next_story.clone());
            return Some(ProgressInfo::new(
                "bmad",
                bmad_info.done,
                bmad_info.total,
                active_item,
            ));
        }
    }

    if let Some(state_map) = read_vergil_state_json(project_dir) {
        if let Some(progress) = resolve_from_state_json(&state_map) {
            return Some(progress);
        }
    }

    resolve_from_markdown(project_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn sample_bmad() -> BmadInfo {
        BmadInfo {
            done: 4,
            review: 2,
            in_progress: 1,
            backlog: 9,
            total: 16,
            next_story: Some("2-3a".to_string()),
        }
    }

    #[test]
    fn priority_bmad_over_state_json_over_markdown_over_none() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path();
        fs::create_dir_all(proj.join(".vergil")).unwrap();
        fs::create_dir_all(proj.join("docs")).unwrap();

        fs::write(
            proj.join(".vergil").join("state.json"),
            r#"{"progress":{"done":2,"total":5,"active_item":"Build parser"}}"#,
        )
        .unwrap();
        fs::write(
            proj.join("TASKS.md"),
            "- [x] Init repo\n- [ ] Write docs\n",
        )
        .unwrap();

        // 1. BMAD wins when total > 0
        let bmad = sample_bmad();
        let p1 = resolve_progress(proj, Some(&bmad), Some("2-2b")).unwrap();
        assert_eq!(p1.source, "bmad");
        assert_eq!(p1.done, 4);
        assert_eq!(p1.total, 16);
        assert_eq!(p1.label, "4/16");
        assert_eq!(p1.active_item.as_deref(), Some("2-2b"));

        // BMAD falls back to next_story when active_story is absent
        let p1_next = resolve_progress(proj, Some(&bmad), None).unwrap();
        assert_eq!(p1_next.active_item.as_deref(), Some("2-3a"));

        // 2. Without BMAD (or when BMAD total == 0), `.vergil/state.json` wins
        let empty_bmad = BmadInfo {
            done: 0,
            review: 0,
            in_progress: 0,
            backlog: 0,
            total: 0,
            next_story: None,
        };
        let p2 = resolve_progress(proj, Some(&empty_bmad), None).unwrap();
        assert_eq!(p2.source, "state_json");
        assert_eq!(p2.done, 2);
        assert_eq!(p2.total, 5);
        assert_eq!(p2.label, "2/5");
        assert_eq!(p2.active_item.as_deref(), Some("Build parser"));

        // Top-level tasks_done / tasks_total also supported (including done == 0)
        fs::write(
            proj.join(".vergil").join("state.json"),
            r#"{"tasks_done":0,"tasks_total":4,"active_task":"Bootstrap"}"#,
        )
        .unwrap();
        let p2_top = resolve_progress(proj, None, None).unwrap();
        assert_eq!(p2_top.source, "state_json");
        assert_eq!(p2_top.done, 0);
        assert_eq!(p2_top.total, 4);
        assert_eq!(p2_top.label, "0/4");
        assert_eq!(p2_top.active_item.as_deref(), Some("Bootstrap"));

        // 3. Without BMAD and state.json progress, Markdown checklist wins
        fs::remove_file(proj.join(".vergil").join("state.json")).unwrap();
        let p3 = resolve_progress(proj, None, None).unwrap();
        assert_eq!(p3.source, "markdown");
        assert_eq!(p3.done, 1);
        assert_eq!(p3.total, 2);
        assert_eq!(p3.label, "1/2");
        assert_eq!(p3.active_item.as_deref(), Some("Write docs"));

        // 4. Without any valid source -> None (never 0/0)
        fs::remove_file(proj.join("TASKS.md")).unwrap();
        assert!(resolve_progress(proj, None, None).is_none());
    }

    #[test]
    fn markdown_checklist_precedence_variants_and_empty_files() {
        let tmp = TempDir::new().unwrap();
        let proj = tmp.path();
        fs::create_dir_all(proj.join("docs")).unwrap();

        // Empty or plain-prose TASKS.md does not emit 0/0 and falls through to TODO.md / docs/PLAN.md
        fs::write(proj.join("TASKS.md"), "# Tasks\nNo checklist items here.\n").unwrap();
        fs::write(
            proj.join("docs").join("PLAN.md"),
            "```\n- [ ] inside code block ignored\n```\n* [X] First done\n  - [x] Nested done\n* [ ]   Next   pending item  \n- [ ] Later item\n",
        )
        .unwrap();

        let from_docs = resolve_progress(proj, None, None).unwrap();
        assert_eq!(from_docs.source, "markdown");
        assert_eq!(from_docs.done, 2);
        assert_eq!(from_docs.total, 4);
        assert_eq!(from_docs.label, "2/4");
        assert_eq!(from_docs.active_item.as_deref(), Some("Next pending item"));

        // Root TODO.md beats docs/PLAN.md
        fs::write(proj.join("TODO.md"), "- [x] Only done item\n").unwrap();
        let from_todo = resolve_progress(proj, None, None).unwrap();
        assert_eq!(from_todo.done, 1);
        assert_eq!(from_todo.total, 1);
        assert_eq!(from_todo.label, "1/1");
        assert_eq!(from_todo.active_item, None);

        // Plain prose without checklists everywhere -> None
        fs::remove_file(proj.join("TODO.md")).unwrap();
        fs::write(proj.join("docs").join("PLAN.md"), "Just notes\n- regular bullet\n").unwrap();
        assert!(resolve_progress(proj, None, None).is_none());
    }
}
