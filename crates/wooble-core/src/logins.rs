//! Saving and filling in passwords.
//!
//! - Only for `https` and this computer, never in private tabs, always for exactly the origin of the page.
//! - A page cannot ask for a password: the browser reads the form when the user submits it, and fills it
//!   in only after the user picks a sign-in.
//! - Passwords are not logged, so nothing here derives `Debug`.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use wooble_engine::{EngineInput, EngineKey, EngineMouseButton};
use wooble_storage::Login;
use wooble_types::tr;

use crate::BrowserCore;

const FORMS: &str = include_str!("login_forms.js");
/// How often to look whether the sign-in went through, and for how long.
const CHECK_INTERVAL: Duration = Duration::from_millis(700);
const CHECK_TIME: Duration = Duration::from_secs(30);

/// A submitted form that may turn out to be a successful sign-in.
struct Submitted {
    tab_id: u64,
    login: Login,
    password: String,
    since: Instant,
    checked: Instant,
    /// Does the page still ask for a password?
    asks: Option<Receiver<String>>,
    /// The page moved on; this is the password saved before, to compare.
    saved: Option<Receiver<Option<String>>>,
}

/// A password the user may want to save.
pub struct LoginOffer {
    pub tab_id: u64,
    pub login: Login,
    password: String,
    /// Another password is saved for this name.
    pub update: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoginAnswer {
    Save,
    NotNow,
    Never,
}

#[derive(Default)]
pub(crate) struct Logins {
    saved: Vec<Login>,
    never: Vec<String>,
    /// The tab and the origin where a password field had the focus.
    typed_in: Option<(u64, String)>,
    reading: Option<(u64, String, Receiver<String>)>,
    submitted: Option<Submitted>,
    offer: Option<LoginOffer>,
    saving: Option<(Login, Receiver<Result<(), String>>)>,
    filling: Option<(u64, Login, Receiver<Option<String>>)>,
    filled: Option<Receiver<String>>,
    showing: Option<(Login, Receiver<Option<String>>)>,
}

impl Logins {
    pub(crate) fn open(&mut self, saved: Vec<Login>, never: Vec<String>) {
        (self.saved, self.never) = (saved, never);
    }
}

/// `https://host`, or `http://` on this computer. Nothing else is safe enough for a password.
fn login_origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let local = match url.host()? {
        url::Host::Domain(name) => name == "localhost" || name.ends_with(".localhost"),
        url::Host::Ipv4(address) => address.is_loopback(),
        url::Host::Ipv6(address) => address.is_loopback(),
    };
    (url.scheme() == "https" || url.scheme() == "http" && local).then(|| url.origin().ascii_serialization())
}

fn script(last_line: &str) -> String {
    format!("(() => {{\n{FORMS}\nreturn {last_line};\n}})()")
}

impl BrowserCore {
    /// The origin whose passwords the tab may use.
    fn login_origin_of(&self, tab_id: u64) -> Option<String> {
        let tab = self.tab(tab_id).filter(|_| self.session.is_some() && !self.is_tab_private(tab_id))?;
        login_origin(&tab.url)
    }

    /// Read the form when the user is about to submit it.
    pub(crate) fn watch_login(&mut self, tab_id: u64, input: &EngineInput) {
        let submits = matches!(
            input,
            EngineInput::KeyDown { key: EngineKey::Enter, .. } | EngineInput::MouseDown { button: EngineMouseButton::Left, .. }
        );
        let in_password = self.engine.ime_area(tab_id).is_some_and(|area| area.password);
        if !in_password && (!submits || self.logins.typed_in.is_none()) {
            return;
        }
        let Some(origin) = self.login_origin_of(tab_id).filter(|origin| !self.logins.never.contains(origin)) else { return };
        let here = (tab_id, origin);
        if in_password && self.logins.typed_in.as_ref() != Some(&here) {
            self.logins.typed_in = Some(here.clone());
        }
        if submits && self.logins.typed_in.as_ref() == Some(&here) {
            let answer = self.engine.run_page_script(tab_id, script("read()"));
            self.logins.reading = answer.map(|answer| (here.0, here.1, answer));
        }
    }

    pub(crate) fn poll_logins(&mut self) {
        self.poll_read_form();
        self.poll_submitted();
        self.poll_fill();
        if let Some((_, answer)) = &self.logins.saving
            && let Ok(result) = answer.try_recv()
            && let Some((login, _)) = self.logins.saving.take()
        {
            match result {
                Ok(()) => {
                    if let Err(at) = self.logins.saved.binary_search(&login) {
                        self.logins.saved.insert(at, login);
                    }
                    self.push_toast(tr("Пароль сохранён", "Password saved"));
                }
                Err(error) => self.push_toast(tr!("Пароль не сохранён: {error}", "The password was not saved: {error}")),
            }
        }
    }

    fn poll_read_form(&mut self) {
        let Some((tab_id, origin, answer)) = &self.logins.reading else { return };
        let form = match answer.try_recv() {
            Ok(form) => form,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => String::new(),
        };
        let mut parts = form.splitn(3, '\n');
        if let (Some(from), Some(username), Some(password)) = (parts.next(), parts.next(), parts.next())
            && from == origin
            && !password.is_empty()
        {
            let login = Login { origin: origin.clone(), username: username.to_owned() };
            let now = Instant::now();
            self.logins.submitted =
                Some(Submitted { tab_id: *tab_id, login, password: password.to_owned(), since: now, checked: now, asks: None, saved: None });
        }
        self.logins.reading = None;
    }

    /// Offer to save once the page no longer asks for a password, which a failed sign-in does.
    fn poll_submitted(&mut self) {
        let Some(submitted) = &mut self.logins.submitted else { return };
        if let Some(saved) = &submitted.saved {
            let before = match saved.try_recv() {
                Ok(before) => before,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            if let Some(Submitted { tab_id, login, password, .. }) = self.logins.submitted.take()
                && before.as_ref() != Some(&password)
            {
                self.logins.offer = Some(LoginOffer { tab_id, login, password, update: before.is_some() });
            }
            return;
        }
        let tab_id = submitted.tab_id;
        let loading = self.tabs.iter().find(|tab| tab.id == tab_id).map(|tab| tab.loading);
        let Some(loading) = loading.filter(|_| submitted.since.elapsed() < CHECK_TIME) else {
            self.logins.submitted = None;
            return;
        };
        match submitted.asks.as_ref().map(Receiver::try_recv) {
            Some(Err(TryRecvError::Empty)) if submitted.checked.elapsed() < CHECK_INTERVAL * 4 => {}
            Some(Ok(answer)) if answer == "no" && !loading => {
                submitted.saved = self.session.as_ref().map(|profile| profile.storage.login_password(submitted.login.clone()));
            }
            Some(_) => submitted.asks = None,
            None if !loading && submitted.checked.elapsed() >= CHECK_INTERVAL => {
                submitted.checked = Instant::now();
                submitted.asks = self.engine.run_page_script(tab_id, script("asks()"));
            }
            None => {}
        }
    }

    /// Something above is on its way, so the window must keep drawing frames.
    pub fn is_busy_with_logins(&self) -> bool {
        let logins = &self.logins;
        logins.reading.is_some() || logins.submitted.is_some() || logins.saving.is_some() || logins.filling.is_some() || logins.filled.is_some()
    }

    pub fn login_offer(&self) -> Option<&LoginOffer> {
        self.logins.offer.as_ref().filter(|offer| self.active_tab_id == Some(offer.tab_id) || self.split_tab_id == Some(offer.tab_id))
    }

    pub fn answer_login_offer(&mut self, answer: LoginAnswer) {
        let Some((offer, profile)) = self.logins.offer.take().zip(self.session.as_ref()) else { return };
        match answer {
            LoginAnswer::Save => self.logins.saving = Some((offer.login.clone(), profile.storage.save_login(offer.login, offer.password))),
            LoginAnswer::NotNow => {}
            LoginAnswer::Never => self.never_save_logins(&offer.login.origin, true),
        }
    }

    pub fn never_save_logins(&mut self, origin: &str, never: bool) {
        let Some(profile) = &self.session else { return };
        profile.storage.never_save_logins(origin.to_owned(), never);
        self.logins.never.retain(|other| other != origin);
        if never {
            self.logins.never.push(origin.to_owned());
        }
    }

    /// The saved sign-ins for the page of this tab.
    pub fn logins_for(&self, tab_id: u64) -> Vec<Login> {
        let origin = self.login_origin_of(tab_id).filter(|_| !self.logins.saved.is_empty());
        self.logins.saved.iter().filter(|login| Some(&login.origin) == origin.as_ref()).cloned().collect()
    }

    /// Every saved sign-in, and the sites never to ask about.
    pub fn saved_logins(&self) -> (&[Login], &[String]) {
        (&self.logins.saved, &self.logins.never)
    }

    /// Fill in the form of the page. Only for a click of the user.
    pub fn fill_login(&mut self, tab_id: u64, login: Login) {
        if self.login_origin_of(tab_id).as_ref() == Some(&login.origin)
            && let Some(profile) = &self.session
        {
            self.logins.filling = Some((tab_id, login.clone(), profile.storage.login_password(login)));
        }
    }

    fn poll_fill(&mut self) {
        if let Some((tab_id, login, answer)) = &self.logins.filling {
            let password = match answer.try_recv() {
                Err(TryRecvError::Empty) => return,
                answer => answer.ok().flatten(),
            };
            let same_page = self.login_origin_of(*tab_id).as_ref() == Some(&login.origin);
            match password {
                Some(password) if same_page => {
                    let text = |text: &str| serde_json::Value::from(text).to_string();
                    let call = format!("fill({}, {}, {})", text(&login.origin), text(&login.username), text(&password));
                    self.logins.filled = self.engine.run_page_script(*tab_id, script(&call));
                }
                Some(_) => {}
                None => self.push_toast(unreadable()),
            }
            self.logins.filling = None;
        }
        match self.logins.filled.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(answer) => {
                self.logins.filled = None;
                if answer.is_ok_and(|answer| answer == "none") {
                    self.push_toast(tr("На странице нет поля для пароля", "The page has no password field"));
                }
            }
        }
    }

    /// Ask for the password of `login` to show it. The answer comes from [`Self::shown_password`].
    pub fn show_password(&mut self, login: &Login) {
        self.logins.showing = self.session.as_ref().map(|profile| (login.clone(), profile.storage.login_password(login.clone())));
    }

    /// The password asked for last, once.
    pub fn shown_password(&mut self) -> Option<(Login, String)> {
        let password = match self.logins.showing.as_ref()?.1.try_recv() {
            Err(TryRecvError::Empty) => return None,
            answer => answer.ok().flatten(),
        };
        let (login, _) = self.logins.showing.take()?;
        if password.is_none() {
            self.push_toast(unreadable());
        }
        password.map(|password| (login, password))
    }

    pub fn delete_login(&mut self, login: &Login) {
        if let Some(profile) = &self.session {
            profile.storage.delete_login(login.clone());
        }
        self.logins.saved.retain(|other| other != login);
    }
}

fn unreadable() -> &'static str {
    tr("Windows не расшифровала пароль. Так бывает после переноса профиля на другой компьютер", "Windows did not decrypt the password. This happens when the profile came from another computer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_belong_to_secure_origins() {
        for (url, origin) in [
            ("https://a.test/login?x=1", Some("https://a.test")),
            ("https://a.test:8443/", Some("https://a.test:8443")),
            ("https://user@A.test/", Some("https://a.test")),
            ("http://localhost:3000/x", Some("http://localhost:3000")),
            ("http://127.0.0.1/", Some("http://127.0.0.1")),
            ("http://a.test/", None),
            ("http://localhost.evil.test/", None),
            ("http://127.0.0.1.evil.test/", None),
            ("wooble://passwords", None),
            ("data:text/html,x", None),
            ("file:///C:/x.html", None),
        ] {
            assert_eq!(login_origin(url).as_deref(), origin, "{url}");
        }
    }
}
