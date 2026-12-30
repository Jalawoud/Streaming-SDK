//! Bounded plain-text contributions per approved hook. Only hook control
//! threads enter this registry. A renderer can propose, never attest, a click.
use super::*;
use std::sync::Weak;

const LIMIT: usize = 8;
const LEASE: Duration = Duration::from_secs(2);

pub(super) struct Row {
    source: Weak<()>,
    current: Current,
    last: Instant,
    owner: String,
    surface: String,
    digest: Option<[u8; 32]>,
    id: String,
    label: String,
    action: bool,
    // Replacing or withdrawing an element invalidates every renderer alias,
    // including any with a trusted review in progress.
    version: Arc<()>,
    queued: Option<(Instant, Current)>,
}

impl Row {
    fn active(&self) -> bool {
        self.last.elapsed() < LEASE && (self.current)()
    }
    fn available(&self) -> bool {
        self.action
            && self
                .queued
                .as_ref()
                .is_none_or(|(at, live)| at.elapsed() >= LEASE || !live())
    }
}

pub(super) struct Alias {
    version: Weak<()>,
    token: String,
    sampled: Instant,
}

impl Scope {
    // Do not retain a worker, a launcher or a session through a queued event.
    fn menu_guard(&self) -> Result<Current> {
        let current = self.current.clone();
        let revoked = self.launcher.as_ref().ok_or("no viewer")?.revoked.clone();
        let generation = fields::generation();
        Ok(Arc::new(move || {
            !revoked.load(Ordering::Acquire) && generation == fields::generation() && current()
        }))
    }

    pub(super) fn menu_publish(&self, items: &[(&str, &str)]) -> Result<Vec<u8>> {
        let surface = self.menu_surface().ok_or("menu contribution unavailable")?;
        let allowed = if surface == "menu" {
            self.grants.contains(&Grant::MenuContribute)
        } else {
            self.grants.contains(&Grant::SurfaceContribute)
        };
        if self.read != Some(true) || !allowed {
            return Err("menu contribution unavailable".into());
        }
        let source = Arc::downgrade(&self.lifetime);
        let mut rows = self.viewer.menu.lock().map_err(|_| "menu unavailable")?;
        rows.retain(Row::active);
        // Neither a capacity refusal nor a malformed batch may displace an
        // existing contribution. Replace the complete set under one lock.
        let others = rows
            .iter()
            .filter(|r| r.surface == surface && !r.source.ptr_eq(&source))
            .count();
        if others + items.len() > LIMIT {
            return Err("menu full".into());
        }
        let current = self.menu_guard()?;
        let last = Instant::now();
        rows.retain(|r| r.surface != surface || !r.source.ptr_eq(&source));
        for &(id, label) in items {
            rows.push(Row {
                source: source.clone(),
                current: current.clone(),
                last,
                owner: self.id.clone(),
                surface: surface.to_owned(),
                digest: self.digest,
                id: id.to_owned(),
                label: label.to_owned(),
                action: if surface == "menu" {
                    self.grants.contains(&Grant::MenuAction)
                } else {
                    self.grants.contains(&Grant::SurfaceAction)
                },
                version: Arc::new(()),
                queued: None,
            });
        }
        Ok(serde_json::to_vec(
            &json!({"version":1,"published":!items.is_empty()}),
        )?)
    }

    // Renew only a currently live publication. A slow or restarted producer
    // must publish again and never receives the previous incarnation's click.
    pub(super) fn menu_poll(&self) -> Result<(bool, Option<String>)> {
        let Some(surface) = self.menu_surface() else {
            return Ok((false, None));
        };
        let can_act = if surface == "menu" {
            self.grants.contains(&Grant::MenuAction)
        } else {
            self.grants.contains(&Grant::SurfaceAction)
        };
        let source = Arc::downgrade(&self.lifetime);
        let mut rows = self.viewer.menu.lock().map_err(|_| "menu unavailable")?;
        let now = Instant::now();
        let mut published = false;
        let mut oldest = None;
        for row in rows
            .iter_mut()
            .filter(|r| r.surface == surface && r.source.ptr_eq(&source) && r.active())
        {
            row.last = now;
            published = true;
            if let Some((at, current)) = &row.queued {
                if !can_act || at.elapsed() >= LEASE || !current() {
                    row.queued = None;
                } else if oldest.as_ref().is_none_or(|(time, _)| at < time) {
                    oldest = Some((*at, row));
                }
            }
        }
        let action = oldest.and_then(|(_, row)| {
            let (_, current) = row.queued.take()?;
            (current() && row.active()).then(|| row.id.clone())
        });
        Ok((published, action))
    }

    // A read-only renderer gets no activation capability. Even two approved
    // renderers looking at the same row receive unrelated, private tokens.
    pub(super) fn menu_list(&mut self) -> Result<Vec<Value>> {
        let surface = self
            .menu_surface()
            .ok_or("menu read unavailable")?
            .to_owned();
        let can_activate = if surface == "menu" {
            self.grants.contains(&Grant::MenuActivate)
        } else {
            self.grants.contains(&Grant::SurfaceActivate)
        };
        let mut rows = self.viewer.menu.lock().map_err(|_| "menu unavailable")?;
        // Expiry cleanup is global, but a reader can only project its own
        // partition. Filtering with retain here would let one surface erase
        // every live row published on another surface.
        rows.retain(Row::active);
        // Keep the token stable across polls of this exact registration.
        // A redraw may be less frequent than polling. Never carry an alias
        // across a stall, busy row, replacement or even an equal-label ABA.
        let previous = std::mem::take(&mut self.menu_aliases);
        let mut list = Vec::with_capacity(rows.len());
        for row in rows.iter().filter(|row| row.surface == surface) {
            let mut display = json!({"owner":row.owner,"label":row.label});
            if can_activate && row.available() {
                let version = Arc::downgrade(&row.version);
                let token = previous
                    .iter()
                    .find(|a| a.version.ptr_eq(&version) && a.sampled.elapsed() < LEASE)
                    .map(|a| a.token.clone())
                    .or_else(|| {
                        let mut random = [0; 32];
                        openssl::rand::rand_bytes(&mut random)
                            .ok()
                            .map(|_| hex::encode(random))
                    });
                if let Some(token) = token {
                    display["revision"] = Value::String(token.clone());
                    self.menu_aliases.push(Alias {
                        version,
                        token,
                        sampled: Instant::now(),
                    });
                }
            }
            list.push(display);
        }
        Ok(list)
    }

    fn menu_resolve<'a>(&self, rows: &'a mut [Row], revision: &str) -> Result<&'a mut Row> {
        if self.read != Some(true)
            || self.menu_surface().is_none_or(|surface| {
                if surface == "menu" {
                    !self.grants.contains(&Grant::MenuRead)
                        || !self.grants.contains(&Grant::MenuActivate)
                } else {
                    !self.grants.contains(&Grant::SurfaceRead)
                        || !self.grants.contains(&Grant::SurfaceActivate)
                }
            })
        {
            return Err("menu activation unavailable".into());
        }
        let alias = self
            .menu_aliases
            .iter()
            .find(|a| a.token == revision)
            .ok_or("unknown row")?;
        rows.iter_mut()
            .find(|r| {
                Some(r.surface.as_str()) == self.menu_surface()
                    && alias.version.ptr_eq(&Arc::downgrade(&r.version))
                    && r.active()
                    && r.available()
            })
            .ok_or_else(|| "stale row".into())
    }

    pub(super) fn menu_question(&self, revision: &str) -> Result<Value> {
        if !self
            .menu_aliases
            .iter()
            .any(|a| a.token == revision && a.sampled.elapsed() < LEASE)
        {
            return Err("expired menu snapshot".into());
        }
        let mut rows = self.viewer.menu.lock().map_err(|_| "menu unavailable")?;
        let row = self.menu_resolve(&mut rows, revision)?;
        let mut question = json!({"op":"activate","owner":row.owner,"image":row.digest.map(hex::encode),"label":row.label});
        if row.surface != "menu" {
            question["surface"] = Value::String(row.surface.clone());
        }
        Ok(question)
    }

    pub(super) fn menu_activate(&mut self, revision: &str) -> Result<Vec<u8>> {
        let mut rows = self.viewer.menu.lock().map_err(|_| "menu unavailable")?;
        let row = self.menu_resolve(&mut rows, revision)?;
        let current = self.menu_guard()?;
        if !current() {
            return Err("retired renderer".into());
        }
        // Consume this review for all renderers. Even if the action arrives
        // between two polls, no observer may reuse a pre-selection token.
        row.version = Arc::new(());
        row.queued = Some((Instant::now(), current));
        self.menu_aliases.clear();
        Ok(br#"{"version":1,"queued":true}"#.to_vec())
    }
}

#[cfg(test)]
mod tests;
