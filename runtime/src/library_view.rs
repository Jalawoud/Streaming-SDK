//! Display-only contributions for an application-approved set of titles.
//! Never replace the source catalog, selection keys or launch preflight.
use crate::{control::Result, cooperative::Binding, participation::ViewerHooks};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, sync::Arc, time::Duration};
use streaming_plugin_groups::{Method, inspect};

const LIMIT: usize = 64;
const MAX_CONTRIBUTORS: usize = 8;
const PROJECT: Method<Vec<Row>, Vec<Edit>> = Method::new("streaming.library", 1, 0, "project");

/// A title selected by the application from a verified library. Running
/// state is kept in the application and never included in the worker call.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryTitle {
    pub title: String,
    pub running: bool,
}

/// Aligned with the original selection. Show the source title alongside
/// any contributed alias. An invisible row remains in the source catalog.
#[derive(Debug, Serialize, PartialEq)]
pub struct LibraryDecoration {
    pub alias: Option<String>,
    pub order: i32,
    pub visible: bool,
}

#[derive(Serialize)]
struct Row {
    slot: u32,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    slot: u32,
    title: String,
    order: i16,
    visible: bool,
}

fn rows(items: &[LibraryTitle]) -> Result<Vec<Row>> {
    if !(1..=LIMIT).contains(&items.len())
        || items
            .iter()
            .any(|item| !crate::hosts::valid_text(&item.title))
    {
        return Err("invalid display selection".into());
    }
    Ok(items
        .iter()
        .enumerate()
        .map(|(i, item)| Row {
            slot: (i + 1) as u32,
            title: item.title.clone(),
        })
        .collect())
}

fn decorate(items: &[LibraryTitle], projections: Vec<Vec<Edit>>) -> Result<Vec<LibraryDecoration>> {
    // Each worker saw the original titles, never a sibling’s reply. Validate
    // the entire set before publishing anything. The first changed title
    // and first nonzero order in operator order win independently. Filtering
    // is cumulative. Identity and running state stay in the application.
    let mut hooks = ViewerHooks::default();
    for (index, mut edits) in projections.into_iter().enumerate() {
        if edits.len() != items.len() {
            return Err("incomplete library projection".into());
        }
        edits.sort_by_key(|row| row.slot);
        for (i, edit) in edits.iter_mut().enumerate() {
            if edit.slot as usize != i + 1 || !crate::hosts::valid_text(&edit.title) {
                return Err("invalid library projection".into());
            }
            if edit.title == items[i].title {
                // Empty input is already forbidden. Use it only locally to
                // distinguish a neutral reply from an intentional rename.
                edit.title.clear();
            }
        }
        let edits = Arc::new(edits);
        let enrich = edits.clone();
        // Later entries run first. Earlier non-neutral edits override them.
        let binding = || Binding::new(format!("display-{index}")).priority(index as i32);
        hooks
            .library_enrich
            .decorate(binding(), move |slot, listing| {
                let edit = &enrich[*slot as usize - 1];
                if !edit.title.is_empty() {
                    listing.title.clone_from(&edit.title);
                }
                if edit.order != 0 {
                    listing.order = i32::from(edit.order);
                }
            })
            .map_err(|_| "could not bind display edits")?;
        hooks
            .library_filter
            .contribute(binding(), move |slot, _| {
                Some(edits[*slot as usize - 1].visible)
            })
            .map_err(|_| "could not bind display filter")?;
    }
    Ok(items
        .iter()
        .enumerate()
        .map(
            |(i, original)| match hooks.listing((i + 1) as u32, original.title.clone()) {
                Some(listing) => LibraryDecoration {
                    alias: (listing.title != original.title).then_some(listing.title),
                    order: listing.order,
                    visible: true,
                },
                None => LibraryDecoration {
                    alias: None,
                    order: 0,
                    visible: original.running,
                },
            },
        )
        .collect())
}

/// Project up to 64 explicitly selected public titles through a dedicated
/// worker. Call after initializing this runtime. The trusted operator
/// approves both the exact deployment receipt and the selected data scope.
/// Run away from presentation or input threads. On failure keep the original
/// library. Never use a contributed label for approval or app lookup.
pub fn project_library(
    review: &Path,
    approved_receipt: &str,
    items: &[LibraryTitle],
) -> Result<Vec<LibraryDecoration>> {
    project(&[(review, approved_receipt)], items)
}

type Review<'a> = (&'a Path, &'a str);

fn reviews<'a>(mut args: &[&'a str]) -> Result<Vec<Review<'a>>> {
    let mut approved = Vec::new();
    loop {
        let [file, receipt, rest @ ..] = args else {
            return Err("expected FILE APPROVED_RECEIPT for each library worker".into());
        };
        if approved.len() == MAX_CONTRIBUTORS {
            return Err("at most eight library workers per request".into());
        }
        if approved.iter().any(|&(_, prior)| prior == *receipt) {
            return Err("duplicate library approval".into());
        }
        approved.push((Path::new(*file), *receipt));
        match rest {
            [] => return Ok(approved),
            ["and", more @ ..] => args = more,
            _ => return Err("expected 'and' between library workers".into()),
        }
    }
}

fn project(approved: &[Review<'_>], items: &[LibraryTitle]) -> Result<Vec<LibraryDecoration>> {
    let input = rows(items)?;
    let inspect_current = |&(file, receipt): &Review<'_>| -> Result<_> {
        let proposal = inspect(crate::application().id, file)?;
        if proposal.receipt() != receipt {
            return Err("library approval does not match the current deployment".into());
        }
        Ok(proposal)
    };
    // Reject an invalid approval anywhere in the set before sharing rows
    // with the first contributor. Keep only one worker image open at a time.
    if approved.len() > 1 {
        for review in approved {
            inspect_current(review)?;
        }
    }
    let mut projections = Vec::with_capacity(approved.len());
    for review in approved {
        projections.push(inspect_current(review)?.call_isolated(
            review.1,
            PROJECT,
            &input,
            Duration::from_millis(750),
        )?);
    }
    // Each call checks its own approval on return. Re-check earlier
    // deployments in case one was withdrawn while a later worker ran.
    for review in &approved[..approved.len().saturating_sub(1)] {
        inspect_current(review)?;
    }
    decorate(items, projections)
}

pub(super) fn command(args: &[&str]) -> Result<()> {
    let approved = reviews(args)?;
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(65537)
        .read_to_end(&mut input)?;
    if input.len() > 65536 {
        return Err("library selection too large".into());
    }
    let items: Vec<LibraryTitle> = serde_json::from_slice(&input)?;
    let result = project(&approved, &items)?;
    serde_json::to_writer(std::io::stdout().lock(), &result)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(value: &str, running: bool) -> LibraryTitle {
        LibraryTitle {
            title: value.into(),
            running,
        }
    }
    fn edit(slot: u32, value: &str, visible: bool) -> Edit {
        Edit {
            slot,
            title: value.into(),
            order: -7,
            visible,
        }
    }

    #[test]
    fn display_order_and_alias_stay_separate_from_the_source() {
        let items = [
            title("one", false),
            title("two", true),
            title("three", false),
        ];
        let wire = serde_json::to_value(rows(&items).unwrap()).unwrap();
        assert_eq!(wire[1], serde_json::json!({"slot":2,"title":"two"}));
        let view = decorate(
            &items,
            vec![vec![
                edit(3, "three", false),
                edit(1, "A", true),
                edit(2, "B", false),
            ]],
        )
        .unwrap();
        assert_eq!(view[0].alias.as_deref(), Some("A"));
        assert_eq!(view[0].order, -7);
        assert!(view[1].visible && view[1].alias.is_none());
        assert!(!view[2].visible);
        assert_eq!(items[0].title, "one");
    }

    #[test]
    fn independent_edits_combine_by_field_and_filter_without_partial_publication() {
        let items = [
            title("One", false),
            title("Two", false),
            title("Three", true),
        ];
        let first = || {
            vec![
                Edit {
                    order: 0,
                    ..edit(1, "One", true)
                },
                edit(2, "First", true),
                edit(3, "Three", false),
            ]
        };
        let next = || {
            vec![
                edit(1, "Alias", true),
                Edit {
                    order: 45,
                    ..edit(2, "Later", true)
                },
                edit(3, "Hidden", true),
            ]
        };
        let result = decorate(&items, vec![first(), next()]).unwrap();
        assert_eq!(result[0].alias.as_deref(), Some("Alias"));
        assert_eq!(result[0].order, -7);
        assert_eq!(result[1].alias.as_deref(), Some("First"));
        assert_eq!(result[1].order, -7);
        assert!(result[2].visible && result[2].alias.is_none());
        let swapped = decorate(&items, vec![next(), first()]).unwrap();
        assert_eq!(swapped[1].alias.as_deref(), Some("Later"));
        assert_eq!(swapped[1].order, 45);
        let mut broken = next();
        broken[2].slot = 1;
        assert!(decorate(&items, vec![first(), broken]).is_err());
        let mut hidden = next();
        hidden[0].visible = false;
        let result = decorate(&items, vec![first(), hidden]).unwrap();
        assert!(!result[0].visible);
    }

    #[test]
    fn library_workers_require_separate_complete_approvals_with_a_bound() {
        assert!(reviews(&[]).is_err());
        assert!(reviews(&["a", "r", "and"]).is_err());
        assert!(reviews(&["a", "r", "and", "b", "r"]).is_err());
        assert!(reviews(&["a", "r", "b", "s"]).is_err());
        let mut args = vec!["file", "one"];
        for receipt in ["two", "three", "four", "five", "six", "seven", "eight"] {
            args.extend(["and", "file", receipt]);
        }
        assert_eq!(reviews(&args).unwrap().len(), MAX_CONTRIBUTORS);
        args.extend(["and", "file", "nine"]);
        assert!(reviews(&args).is_err());
    }

    #[test]
    fn reject_unscoped_ambiguous_or_unsafe_edits_as_one_unit() {
        assert!(rows(&[]).is_err());
        assert!(rows(&(0..65).map(|_| title("X", false)).collect::<Vec<_>>()).is_err());
        let items = [title("one", false), title("two", false)];
        for bad in [
            edit(1, "duplicate", true),
            edit(0, "zero", true),
            edit(3, "outside", false),
            edit(2, "bad\nlabel", true),
            edit(2, "bad\u{202e}label", true),
            edit(2, &"a".repeat(513), true),
            edit(2, " ", true),
        ] {
            assert!(decorate(&items, vec![vec![edit(1, "ok", true), bad]]).is_err());
        }
        assert!(decorate(&items, vec![vec![edit(1, "ok", true)]]).is_err());
        for raw in [
            r#"{"slot":1,"title":"X","order":0,"visible":true,"appid":2}"#,
            r#"{"slot":1,"title":"X","order":32768,"visible":true}"#,
            r#"{"slot":1,"title":"X","order":0,"visible":1}"#,
        ] {
            assert!(serde_json::from_str::<Edit>(raw).is_err());
        }
    }
}
