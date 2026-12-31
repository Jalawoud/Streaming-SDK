//! Select a keyboard-only panel using the already authorized media roles.
//! No descriptor, input stream or controller handle crosses worker channels.
use super::*;
use crate::viewer::navigation::keyboard::Binding;
use std::sync::OnceLock;
use streaming_client_input::policy::MenuShortcut;
use streaming_client_plugins::viewer::Current;

pub(super) struct Overlay {
    origin: PathBuf,
    binding: OnceLock<(MenuShortcut, Current)>,
    controller: OnceLock<Option<MenuShortcut>>,
    pub(super) hook: Arc<AtomicBool>,
    retired: Arc<AtomicBool>,
}

impl Overlay {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            origin: path.to_owned(),
            binding: OnceLock::new(),
            controller: OnceLock::new(),
            hook: Arc::default(),
            retired: Arc::default(),
        }
    }
}

// Controllers that translate their primary shortcut themselves can
// declare a separate sandbox choice. Keep an explicit opt-out distinct
// from an older binding with no such setting.
pub(in crate::plugins::native) fn bind_controller_shortcut(factory: &abi::Factory) {
    if let Some(choice) = factory.setting("sandbox_shortcut")
        && let Some(owner) = factory.module().external_owner::<Owner>()
    {
        let _ = owner
            ._channel
            .menu
            .controller
            .set(MenuShortcut::parse(choice));
    }
}

pub(in crate::plugins::native) fn controller_shortcut(
    module: &abi::Module,
) -> Option<MenuShortcut> {
    let channel = &module.external_owner::<Owner>()?._channel;
    channel.menu.controller.get().copied().flatten()
}

// Only the trusted factory sees the launch configuration. A failed Open
// drops its owner, which invalidates the module's activation guard.
pub(in crate::plugins::native) fn bind_menus(factories: &abi::Factories) {
    for (module, setting) in factories.setting("shortcut") {
        if module.claims.is_empty()
            && let Some(shortcut) = MenuShortcut::parse(setting)
            && let Some(owner) = module.external_owner::<Owner>()
        {
            let menu = &owner._channel.menu;
            let _ = menu.binding.set((shortcut, module.activation_guard()));
        }
    }
}

pub(in crate::plugins::native) fn retire_menu(module: &abi::Module) {
    if let Some(owner) = module.external_owner::<Owner>() {
        owner._channel.menu.retired.store(true, Ordering::Release);
    }
}

// The desktop observer and overlay already share the exact same channel,
// including path, image digest, suffix and activation. The isolated source
// has its own dispatcher and can never opt a different library into this.
pub(in crate::plugins::native) fn paired_menu(
    desktop: &abi::Module,
    source: &abi::Module,
    suffix: &str,
) -> Option<Binding> {
    let channel = &desktop.external_owner::<Owner>()?._channel;
    let controller = &source.external_owner::<Owner>()?._channel;
    let menu = &channel.menu;
    let (draw_shortcut, drawing) = menu.binding.get()?;
    let companion = menu.hook.load(Ordering::Acquire);
    let shortcut = match (controller.menu.controller.get(), companion) {
        (None, false) => *draw_shortcut,
        (Some(Some(choice)), true) => *choice,
        _ => return None,
    };
    if channel.digest != controller.digest
        || menu.origin != controller.menu.origin
        || !active(channel)
        || !active(controller)
        || menu.retired.load(Ordering::Acquire)
        || !drawing()
    {
        return None;
    }
    let hook = menu.hook.clone();
    let retired = menu.retired.clone();
    let drawing = drawing.clone();
    let mapper = desktop.activation_guard();
    let pads = source.activation_guard();
    Some(Binding {
        suffix: suffix.into(),
        image: channel.digest,
        shortcut,
        companion,
        current: Arc::new(move || {
            hook.load(Ordering::Acquire) == companion
                && !retired.load(Ordering::Acquire)
                && drawing()
                && mapper()
                && pads()
        }),
    })
}
