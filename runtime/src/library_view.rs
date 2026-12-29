//! Display-only contributions for an application-approved set of titles.
//! Never replace the source catalog, selection keys or launch preflight.
use crate::{control::Result, cooperative::Binding, participation::ViewerHooks};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, sync::Arc, time::Duration};
use streaming_plugin_groups::{Method, inspect};

const LIMIT: usize = 64;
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

fn decorate(items: &[LibraryTitle], mut edits: Vec<Edit>) -> Result<Vec<LibraryDecoration>> {
    if edits.len() != items.len() {
        return Err("incomplete library projection".into());
    }
    edits.sort_by_key(|row| row.slot);
    for (i, edit) in edits.iter().enumerate() {
        if edit.slot as usize != i + 1 || !crate::hosts::valid_text(&edit.title) {
            return Err("invalid library projection".into());
        }
    }
    // Per-request hooks expire with this snapshot. They cannot replace or
    // register global callbacks in the embedding application.
    let edits = Arc::new(edits);
    let enrich = edits.clone();
    let mut hooks = ViewerHooks::default();
    hooks
        .library_enrich
        .decorate(Binding::new("display"), move |slot, listing| {
            let edit = &enrich[*slot as usize - 1];
            listing.title.clone_from(&edit.title);
            listing.order = i32::from(edit.order);
        })
        .map_err(|_| "could not bind display edits")?;
    hooks
        .library_filter
        .contribute(Binding::new("display"), move |slot, _| {
            Some(edits[*slot as usize - 1].visible)
        })
        .map_err(|_| "could not bind display filter")?;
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
    let input = rows(items)?;
    let edits = inspect(crate::application().id, review)?.call_isolated(
        approved_receipt,
        PROJECT,
        &input,
        Duration::from_millis(750),
    )?;
    decorate(items, edits)
}

pub(super) fn command(review: &Path, receipt: &str) -> Result<()> {
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(65537)
        .read_to_end(&mut input)?;
    if input.len() > 65536 {
        return Err("library selection too large".into());
    }
    let items: Vec<LibraryTitle> = serde_json::from_slice(&input)?;
    let result = project_library(review, receipt, &items)?;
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
            vec![
                edit(3, "three", false),
                edit(1, "A", true),
                edit(2, "B", false),
            ],
        )
        .unwrap();
        assert_eq!(view[0].alias.as_deref(), Some("A"));
        assert_eq!(view[0].order, -7);
        assert!(view[1].visible && view[1].alias.is_none());
        assert!(!view[2].visible);
        assert_eq!(items[0].title, "one");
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
            assert!(decorate(&items, vec![edit(1, "ok", true), bad]).is_err());
        }
        assert!(decorate(&items, vec![edit(1, "ok", true)]).is_err());
        for raw in [
            r#"{"slot":1,"title":"X","order":0,"visible":true,"appid":2}"#,
            r#"{"slot":1,"title":"X","order":32768,"visible":true}"#,
            r#"{"slot":1,"title":"X","order":0,"visible":1}"#,
        ] {
            assert!(serde_json::from_str::<Edit>(raw).is_err());
        }
    }
}
