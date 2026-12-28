use super::super::*;

impl<Role> Factories<Role> {
    pub(crate) fn isolated_fixture(slot: Slot, root: &Path) -> Result<Self> {
        let arranged = slot.arranged(root, &[])?;
        // SAFETY: isolated supplies only host-owned callback tables.
        let factories = unsafe { abi::Factories::load_with(slot, arranged, Some(isolated))? };
        assert!(
            !factories.is_empty(),
            "no {} worker loaded",
            slot.interface()
        );
        Ok(Self(factories, PhantomData))
    }
}

impl Plugins<Stream> {
    pub(crate) fn isolated_hooks(root: &Path, mode: Mode) -> Result<Self> {
        Factories::<Stream>::isolated_fixture(Slot::SessionHooks, root)?.open(
            video_open(mode, Profile::H264),
            ptr::null_mut(),
            0,
        )
    }
}
