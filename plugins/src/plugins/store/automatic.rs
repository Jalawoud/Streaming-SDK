//! One launcher-initiated pass. No background service, installation of new
//! IDs, automatic trust decisions or network I/O under the library lock.
use super::*;
use crate::plugins::{protocol, repository::release};

pub(super) fn eligible(state: &State, repo: &str, id: &str) -> Result<bool> {
    let Some(pkg) = state.installed.get(id) else {
        return Ok(false);
    };
    if pkg.local() || pkg.repo != repo {
        return Ok(false);
    }
    let source = state.repositories.get(repo).ok_or(Problem::UnknownRepo)?;
    let Some(next) = source.catalog.candidate(id, state.previews(repo, id)) else {
        return Ok(false);
    };
    if !protocol::newer(&next.version, &pkg.manifest.version)
        || next.publisher != pkg.manifest.publisher
        || (repo != OFFICIAL && pkg.key != source.key)
        || state.platform_detail(next).is_some()
    {
        return Ok(false);
    }
    state.verify_installed(id)?;
    protocol::check_review(state, repo, id, Some(&pkg.manifest), None)?;
    Ok(true)
}

fn refresh(manager: &Manager, old: &Source, previews: bool) -> Result<()> {
    let repo = &old.address;
    if repo == OFFICIAL {
        // hydrate() always loads the catalog pinned by this backend.
        return Ok(());
    }
    let (next, files) = if let Some(url) = repo.strip_prefix("release:") {
        let channel = if previews { "prerelease" } else { "stable" };
        let (next, files) = release::load(url, channel)?.refresh(old)?;
        (next, Some(files))
    } else {
        (repository::refresh(old)?, None)
    };
    if next.key != old.key || next.address != *repo {
        return Err(Problem::KeyChanged.into());
    }
    if &next == old && files.is_none() {
        return Ok(());
    }
    change(manager, |state| {
        if state.repositories.get(repo) != Some(old) {
            return Err(Problem::Busy.into());
        }
        state.repositories.insert(repo.clone(), next);
        if let Some(files) = files {
            state.release_files.insert(repo.clone(), files);
        }
        Ok(())
    })
}

pub(super) fn apply(
    state: &mut State,
    snapshot: &State,
    repo: &str,
    id: &str,
    payload: (Vec<u8>, Vec<u8>),
) -> Result<()> {
    // Never overwrite a concurrent manual update, source change or channel
    // switch. Reuse the current enabled state and settings under the lock.
    if state.repositories.get(repo) != snapshot.repositories.get(repo)
        || state.previews(repo, id) != snapshot.previews(repo, id)
        || state.installed.get(id).map(|p| &p.manifest)
            != snapshot.installed.get(id).map(|p| &p.manifest)
        || !eligible(state, repo, id)?
    {
        return Err(Problem::Busy.into());
    }
    state.install_with(repo, id, true, |_, _, _| Ok(payload))
}

fn update_one(manager: &Manager, snapshot: &State, repo: &str, id: &str) -> Result<bool> {
    if !eligible(snapshot, repo, id)? {
        return Ok(false);
    }
    let source = &snapshot.repositories[repo];
    let next = source
        .catalog
        .candidate(id, snapshot.previews(repo, id))
        .ok_or(Problem::NotAvailable)?;
    let payload = snapshot.artifact(source, next)?;
    change(manager, |state| apply(state, snapshot, repo, id, payload))?;
    Ok(true)
}

pub(crate) fn update_installed(manager: &Manager) -> Result<usize> {
    let initial = read(manager)?;
    let mut groups = BTreeMap::<(&str, bool), Vec<&str>>::new();
    for (id, pkg) in &initial.installed {
        if pkg.local() || pkg.repo.starts_with("zip:") {
            continue;
        }
        let preview_release = pkg.repo.starts_with("release:") && initial.previews(&pkg.repo, id);
        groups
            .entry((&pkg.repo, preview_release))
            .or_default()
            .push(id);
    }
    let mut updated = 0;
    for ((repo, previews), ids) in groups {
        // A failed refresh cannot authorize a stale offer or prevent other
        // repositories from updating. Local ZIP imports remain manual.
        let current = read(manager)?;
        let Some(source) = current.repositories.get(repo) else {
            continue;
        };
        if refresh(manager, source, previews).is_err() {
            continue;
        }
        let snapshot = read(manager)?;
        for id in ids {
            if repo.starts_with("release:") && previews != snapshot.previews(repo, id) {
                continue;
            }
            if let Ok(true) = update_one(manager, &snapshot, repo, id) {
                updated += 1;
            }
        }
    }
    Ok(updated)
}
