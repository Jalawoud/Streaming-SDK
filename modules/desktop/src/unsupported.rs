use super::*;

pub(super) enum Native {}
impl Native {
    pub fn open(_: &str, _: &str) -> Result<Self> {
        Err("no desktop notification service".into())
    }
    pub fn capabilities(&self) -> Capabilities {
        match *self {}
    }
    pub fn show(&mut self, _: Id, _: Notification<'_>) -> Result<()> {
        match *self {}
    }
    pub fn poll(&mut self) -> Option<(Id, Response)> {
        match *self {}
    }
    pub fn close(&mut self, _: Id) {
        match *self {}
    }
}
