//! Windows 10+ WinRT toasts for an unpackaged desktop process.
use super::*;
use std::{marker::PhantomData, rc::Rc, sync::mpsc};
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::{IPropertyValue, TypedEventHandler},
    UI::Notifications::{
        NotificationSetting, ToastActivatedEventArgs, ToastDismissalReason,
        ToastDismissedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{IInspectable, Interface},
};

// Balance WinRT initialization on this worker even on a failed open.
struct Apartment(PhantomData<Rc<()>>);
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after a successful RoInitialize; not Send.
        unsafe { RoUninitialize() }
    }
}

struct Toast {
    notification: ToastNotification,
    activated: i64,
    failed: i64,
    dismissed: i64,
}
impl Drop for Toast {
    fn drop(&mut self) {
        let _ = self.notification.RemoveActivated(self.activated);
        let _ = self.notification.RemoveFailed(self.failed);
        let _ = self.notification.RemoveDismissed(self.dismissed);
    }
}

pub(super) struct Native {
    notifier: ToastNotifier,
    active: BTreeMap<Id, Toast>,
    tx: mpsc::SyncSender<(Id, Response)>,
    rx: mpsc::Receiver<(Id, Response)>,
    _apartment: Apartment,
}

fn response(args: &IInspectable) -> Option<Response> {
    let activation = args.cast::<ToastActivatedEventArgs>().ok()?;
    match activation.Arguments().ok()?.to_string_lossy().as_str() {
        "open" => Some(Response::Activated),
        "reply" => {
            let value = activation.UserInput().ok()?.Lookup(&"text".into()).ok()?;
            let text = value.cast::<IPropertyValue>().ok()?.GetString().ok()?;
            (text.len() <= MAX_REPLY).then(|| Response::Reply(text.to_string_lossy()))
        }
        n => Some(Response::Action(n.parse().ok()?)),
    }
}

impl Native {
    pub fn open(app_id: &str, name: &str) -> Result<Self> {
        // SAFETY: the SDK owns this initialization until Apartment drops.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        let apartment = Apartment(PhantomData);
        // No protocol handler, executable path, COM server or machine registration.
        // Only live notifications can deliver activation back to this instance.
        windows_registry::CURRENT_USER
            .create(format!(r"Software\Classes\AppUserModelId\{app_id}"))?
            .set_string("DisplayName", name)?;
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app_id.into())?;
        if notifier.Setting()? != NotificationSetting::Enabled {
            return Err("Windows notifications disabled".into());
        }
        let (tx, rx) = mpsc::sync_channel(MAX_PENDING * 2);
        Ok(Self {
            notifier,
            active: BTreeMap::new(),
            tx,
            rx,
            _apartment: apartment,
        })
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            actions: true,
            text_input: true,
        }
    }

    pub fn show(&mut self, id: Id, note: Notification<'_>) -> Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&toast::xml(note).into())?;
        let notification = ToastNotification::CreateToastNotification(&doc)?;
        let tx = self.tx.clone();
        let activated = notification.Activated(&TypedEventHandler::<
            ToastNotification,
            IInspectable,
        >::new(move |_, args| {
            if let Some(result) = args.as_ref().and_then(response) {
                let _ = tx.try_send((id, result));
            }
            Ok(())
        }))?;
        let tx = self.tx.clone();
        let failed = notification.Failed(&TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send((id, Response::Closed));
            Ok(())
        }))?;
        let tx = self.tx.clone();
        let dismissed = notification.Dismissed(&TypedEventHandler::<
            ToastNotification,
            ToastDismissedEventArgs,
        >::new(move |_, args| {
            // A timed-out toast can still be used in Notification Center.
            if args.as_ref().and_then(|a| a.Reason().ok())
                == Some(ToastDismissalReason::UserCanceled)
            {
                let _ = tx.try_send((id, Response::Closed));
            }
            Ok(())
        }))?;
        let toast = Toast {
            notification,
            activated,
            failed,
            dismissed,
        };
        self.notifier.Show(&toast.notification)?;
        self.active.insert(id, toast);
        Ok(())
    }

    pub fn poll(&mut self) -> Option<(Id, Response)> {
        self.rx.try_recv().ok()
    }

    pub fn close(&mut self, id: Id) {
        if let Some(toast) = self.active.remove(&id) {
            let _ = self.notifier.Hide(&toast.notification);
        }
    }
}
