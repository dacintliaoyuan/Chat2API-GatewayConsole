use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};
use um_gateway::login::{
    BrowserUnavailable, ControlObservation, CredentialField, LaunchRequest, LoginBrowser,
    LoginBrowserFactory, LoginFailure, LoginPage, VisibleTarget,
};
pub const ACCOUNT: &str = "student";
pub const PASSWORD: &str = "fixture-secret";
pub const TOKEN: &str = "fixture-session";
#[derive(Default)]
pub struct Edge {
    pub launches: AtomicUsize,
    pub headful: AtomicBool,
    pub minimized: AtomicBool,
    pub submitted: AtomicBool,
    pub allow_session: AtomicBool,
}
struct Form {
    edge: Arc<Edge>,
    account: AtomicBool,
    password: AtomicBool,
}
pub struct Factory(pub Arc<Edge>);
impl LoginBrowserFactory for Factory {
    fn resolve_browser(&self) -> Result<PathBuf, BrowserUnavailable> {
        Ok("fixture-edge".into())
    }
    fn launch(&self, r: &LaunchRequest) -> Result<Box<dyn LoginBrowser>, LoginFailure> {
        self.0.launches.fetch_add(1, SeqCst);
        self.0.headful.store(r.headful, SeqCst);
        self.0.minimized.store(r.start_minimized, SeqCst);
        Ok(Box::new(Form {
            edge: self.0.clone(),
            account: false.into(),
            password: false.into(),
        }))
    }
    fn cleanup_profile(&self, _: &Path) {}
}
impl LoginBrowser for Form {
    fn page(&self) -> &dyn LoginPage {
        self
    }
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
}
impl LoginPage for Form {
    fn url(&self) -> String {
        if self.edge.submitted.load(SeqCst) {
            "https://api.duosecurity.com/".into()
        } else {
            "https://websso.um.edu.mo/adfs/ls/".into()
        }
    }
    fn is_closed(&self) -> bool {
        false
    }
    fn read_token(&self) -> Option<String> {
        (self.edge.allow_session.load(SeqCst)
            && (self.edge.submitted.load(SeqCst)
                || (self.edge.headful.load(SeqCst) && !self.edge.minimized.load(SeqCst))))
        .then(|| TOKEN.into())
    }
    fn drop_token(&self) -> Result<(), String> {
        Ok(())
    }
    fn reload(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait(&self, d: Duration) -> Result<(), String> {
        std::thread::sleep(d.min(Duration::from_millis(4)));
        Ok(())
    }
    fn bring_to_front(&self) -> Result<(), String> {
        Ok(())
    }
    fn goto(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn any_visible(&self, _: &[&str]) -> bool {
        false
    }
    fn any_visible_text(&self, _: &[&str]) -> bool {
        false
    }
    fn credential_field(&self, s: &[&str]) -> CredentialField {
        let field = if s.contains(&"input[name=\"UserName\"]") {
            &self.account
        } else {
            &self.password
        };
        if field.load(SeqCst) {
            CredentialField::Filled
        } else {
            CredentialField::Empty
        }
    }
    fn credential_value(&self, _: &[&str]) -> Result<Option<String>, String> {
        Ok(self.account.load(SeqCst).then(|| ACCOUNT.into()))
    }
    fn observe_controls(&self, s: &[&str]) -> Option<ControlObservation> {
        s.contains(&"input[type=\"submit\"]")
            .then(|| ControlObservation {
                matched: 1,
                visible: 1,
                target: Some(VisibleTarget {
                    selector: s[0].into(),
                    index: 0,
                }),
            })
    }
    fn click(&self, _: &VisibleTarget) -> Result<(), String> {
        self.edge.submitted.store(
            self.account.load(SeqCst) && self.password.load(SeqCst),
            SeqCst,
        );
        Ok(())
    }
    fn fill(&self, s: &[&str], value: &str) -> Result<(), String> {
        if s.contains(&"input[name=\"UserName\"]") {
            self.account.store(value == ACCOUNT, SeqCst)
        } else {
            self.password.store(value == PASSWORD, SeqCst)
        }
        Ok(())
    }
    fn duo_requires_confirmation(&self) -> bool {
        true
    }
}
