//! Immutable processing plan. Combine signed tables after verification and
//! strength adjustment so additional publishers add no per-pixel dispatch.
use super::{Filter, LumaLut};

#[derive(Default)]
pub struct FilterStages {
    pub grayscale: bool,
    pub signed: Vec<String>,
    pub table: Option<Box<LumaLut>>,
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    pub local: Vec<super::local::SelectedFilter>,
    pub exclusive: bool,
}

impl From<Filter> for FilterStages {
    fn from(filter: Filter) -> Self {
        let mut stages = Self::default();
        match filter {
            Filter::Grayscale => stages.grayscale = true,
            Filter::Signed(id, table) => stages.append(id, table),
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            Filter::Native(local) => {
                stages.exclusive = local.iter().any(|f| f.exclusive);
                stages.local = local;
            }
            Filter::Composed(plan) => return *plan,
        }
        stages
    }
}

impl FilterStages {
    pub(super) fn append(&mut self, id: String, table: Box<LumaLut>) {
        self.signed.push(id);
        if let Some(prior) = &mut self.table {
            prior.followed_by(&table);
        } else {
            self.table = Some(table);
        }
    }

    /// Keep the original representation for a single, ordinary operation.
    pub(super) fn finish(mut self) -> Option<Filter> {
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        if !self.local.is_empty() {
            return Some(if self.signed.is_empty() && !self.grayscale {
                Filter::Native(self.local)
            } else {
                Filter::Composed(Box::new(self))
            });
        }
        if self.signed.is_empty() {
            self.grayscale.then_some(Filter::Grayscale)
        } else if self.signed.len() == 1 && !self.grayscale && !self.exclusive {
            Some(Filter::Signed(self.signed.pop()?, self.table?))
        } else {
            Some(Filter::Composed(Box::new(self)))
        }
    }
}

impl LumaLut {
    pub(super) fn followed_by(&mut self, next: &Self) {
        for value in &mut self.eight {
            *value = next.eight[usize::from(*value)];
        }
        for value in &mut self.ten {
            *value = next.ten[usize::from(*value)];
        }
    }
}

// Use the same admission rules for the player and the native embedding API.
// Check both directions before starting any worker or provider constructor.
impl TryFrom<(Option<Filter>, &super::packaged::Arranged)> for FilterStages {
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn try_from(
        (selected, packaged): (Option<Filter>, &super::packaged::Arranged),
    ) -> crate::Result<Self> {
        let Some(filter) = selected else {
            return Ok(Self::default());
        };
        let plan = Self::from(filter);
        if let Some(other) = packaged
            .plugins
            .iter()
            .find(|p| plan.exclusive || p.provider.exclusive_claim("video-filter"))
        {
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            let local = plan.local.first().map(|f| f.id.as_str());
            #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
            let local = None;
            let id = plan
                .signed
                .first()
                .map(String::as_str)
                .or(local)
                .unwrap_or(super::GRAYSCALE_ID);
            return Err(format!(
                "{id} and {} cannot compose because one claims exclusive video-filter access",
                other.provider.id()
            )
            .into());
        }
        Ok(plan)
    }
}
