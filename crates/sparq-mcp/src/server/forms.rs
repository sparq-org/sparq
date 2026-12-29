//! Review and commit a set of form changes on the served graph.

use super::{load_shapes, parse_focus_term, parse_shape, McpServer};
use serde::Deserialize;
use serde_json::{json, Value};
use sparq_forms::{ChangeSet, FormDescription, FormOptions, RefusalReason, MAX_CHANGES};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit<'a> {
    focus: &'a str,
    shapes: &'a str,
    format: Option<&'a str>,
    shape: Option<&'a str>,
    changes: ChangeSet,
    based_on: Option<FormDescription>,
    guard: Option<bool>,
    dry_run: Option<bool>,
}

impl McpServer {
    pub(super) fn tool_apply_form_edit(&mut self, args: &Value) -> Result<String, String> {
        // handle_message already bounds the whole request in bytes. Check the
        // structured inputs before loading shapes or deriving anything.
        for key in ["changes", "based_on"] {
            check_depth(&args[key], 0)?;
        }
        let changes = &args["changes"];
        let count = |key: &str| {
            changes[key]
                .as_array()
                .map(Vec::len)
                .ok_or_else(|| format!("changes.{key} must be an array"))
        };
        if count("added")? + count("removed")? > MAX_CHANGES {
            return Err(format!("The edit changes more than {MAX_CHANGES} triples"));
        }
        let edit = Edit::deserialize(args).map_err(|e| format!("Invalid form edit: {e}"))?;
        let focus = parse_focus_term(edit.focus)?;
        let opts = FormOptions {
            shape: edit.shape.map(parse_shape).transpose()?,
            ..FormOptions::default()
        };
        let budget = self.budget();
        let shapes = load_shapes(edit.shapes, edit.format.unwrap_or("turtle"))?;
        let enforce = edit.guard.unwrap_or(true);
        let (mut review, violations) = if enforce {
            sparq_shacl::with_query_budget(budget.clone(), |_| {
                sparq_forms::review_changes(
                    self.graph(),
                    &shapes,
                    &focus,
                    &opts,
                    edit.based_on.as_ref(),
                    edit.changes,
                )
                .map_err(|refusal| refusal.message)
            })??
        } else {
            sparq_forms::review_changes_with_optional_guard(
                self.graph(),
                &shapes,
                &focus,
                &opts,
                edit.based_on.as_ref(),
                edit.changes,
                budget.clone(),
            )
            .map_err(|refusal| refusal.message)?
        };
        if let Some(refusal) = review
            .refusals
            .iter()
            .find(|r| r.reason != RefusalReason::Stale)
        {
            return Err(refusal.message.clone());
        }

        let stale = !review.refusals.is_empty();
        let guard = review.guard.unwrap_or_default();
        review.notes.extend(guard.unchecked);
        let mut applied = false;
        if !stale && !edit.dry_run.unwrap_or(false) && (!enforce || guard.passes) {
            if let Some(update) = &review.update {
                self.apply_update(update, &budget)?;
                applied = true;
            }
        }
        let mut result = json!({
            "applied": applied,
            "violations": violations,
            "new_violations": guard.new,
            "notes": review.notes,
            "update": review.update,
            "form": review.description,
        });
        if stale {
            result["stale"] = json!(true);
        }
        Ok(result.to_string())
    }
}

fn check_depth(value: &Value, depth: usize) -> Result<(), String> {
    if depth > sparq_shacl::path::MAX_DEPTH {
        return Err("Form data is nested too deeply".into());
    }
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| check_depth(item, depth + 1)),
        Value::Object(map) => {
            // Triple terms carry their own nesting inside an N-Triples string.
            if map.get("kind").and_then(Value::as_str) == Some("triple") {
                if let Some(text) = map.get("value").and_then(Value::as_str) {
                    sparq_core::untrusted::check_untrusted(text.as_bytes(), "nt", None)
                        .map_err(|error| format!("Invalid triple term: {error}"))?;
                }
            }
            map.values()
                .try_for_each(|item| check_depth(item, depth + 1))
        }
        _ => Ok(()),
    }
}
