//! Pure decisions over a public discovery snapshot. The caller still needs
//! the host's authenticated response to actually launch or resume a session.

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct Server {
    pub fields: Option<Vec<u8>>,
    pub run: Option<String>,
    pub name: String,
    pub id: String,
    pub state: String,
    pub app: u32,
    pub version: String,
    pub gfe_version: Option<String>,
    pub codecs: u32,
    pub https_port: u16,
    pub sleep_supported: bool,
    pub paired_session_control: bool,
    pub legacy_pyrowave: bool,
    pub addresses: [String; 4],
    pub paired: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    ReportedApp,
    Undetermined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAction {
    Launch,
    Resume,
    ResumePaired,
}

impl SessionAction {
    pub fn is_resume(self) -> bool {
        self != Self::Launch
    }
}

impl Server {
    pub fn activity(&self) -> Activity {
        if self.app == 0 && self.state.ends_with("_SERVER_FREE") {
            Activity::Idle
        } else if self.app != 0 && self.state.ends_with("_SERVER_BUSY") {
            Activity::ReportedApp
        } else {
            Activity::Undetermined
        }
    }

    pub fn session_action(
        &self,
        app: u32,
        resume_requested: Option<bool>,
    ) -> Result<SessionAction> {
        let action = match self.activity() {
            Activity::Idle => SessionAction::Launch,
            Activity::ReportedApp if self.app == app => {
                if self.paired_session_control {
                    SessionAction::ResumePaired
                } else {
                    SessionAction::Resume
                }
            }
            Activity::ReportedApp => return Err("the host reports a different running app".into()),
            Activity::Undetermined => return Err("the host's session state is unclear".into()),
        };
        match resume_requested {
            Some(true) if !action.is_resume() => Err(
                "the app is no longer reported running; refresh the library to launch it".into(),
            ),
            Some(false) if action.is_resume() => {
                Err("the app is already running; refresh the library to resume it".into())
            }
            _ => Ok(action),
        }
    }

    pub fn require_idle(&self) -> Result<()> {
        if self.activity() != Activity::Idle {
            return Err("host does not report an idle session".into());
        }
        Ok(())
    }
}
