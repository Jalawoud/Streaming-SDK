//! Optional policy-only tail of video-decode/1 in media_provider.h.
use super::*;

pub(super) const POLICY: u32 = 32768;
pub(super) type Choose = unsafe extern "C" fn(Context, u32) -> u32;

#[repr(C)]
struct DecoderPolicy {
    base: Table,
    choose: Option<Choose>,
}

// SAFETY: the caller validated the static v1 prefix. Only the declared
// extension can be read beyond it.
pub(super) unsafe fn load(table: *const Table, slot: Slot) -> Result<Option<Choose>> {
    let api = unsafe { &*table };
    if api.capabilities & POLICY == 0 {
        return Ok(None);
    }
    if slot != Slot::Decoder
        || api.capabilities != POLICY
        || api.size < size_of::<DecoderPolicy>() as u32
        || !api.planning_only()
    {
        return Err("invalid decoder policy table".into());
    }
    let choose = unsafe { (*table.cast::<DecoderPolicy>()).choose };
    Ok(Some(choose.ok_or("missing decoder policy callback")?))
}

impl Instance {
    /// Narrow an approved decoder class mask. Bit zero allows software,
    /// bit one hardware. The application retains device selection.
    pub fn decoder_plan(&self, offered: u32) -> Result<u32> {
        let choose = self
            .module
            .extensions
            .decoder_plan
            .ok_or("not a decoder policy")?;
        if !(1..=3).contains(&offered) || !self.plan_active("decoder-plan") {
            return Err("invalid or unapproved decoder offer".into());
        }
        // SAFETY: the checked table and this instance outlive the call.
        // The policy sees a scalar mask and its own context only.
        let selected = unsafe { choose(self.raw().as_ptr(), offered) };
        if selected == 0 || selected & !offered != 0 || !self.plan_active("decoder-plan") {
            return Err("decoder policy declined or exceeded the permitted classes".into());
        }
        Ok(selected)
    }
}
