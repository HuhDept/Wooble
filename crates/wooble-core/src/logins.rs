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
    saving: Vec<(Login, Receiver<Result<(), String>>)>,
    filling: Option<(u64, Login, Receiver<Option<String>>)>,
    filled: Option<(u64, String, Receiver<String>)>,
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
    format!("(() => {{\n'use strict';\n{FORMS}\nreturn {last_line};\n}})()")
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

    /// Clear transient login state belonging to a closed tab.
    pub(crate) fn clear_logins_for_tab(&mut self, tab_id: u64) {
        if self.logins.typed_in.as_ref().is_some_and(|(id, _)| *id == tab_id) {
            self.logins.typed_in = None;
        }
        if self.logins.reading.as_ref().is_some_and(|(id, _, _)| *id == tab_id) {
            self.logins.reading = None;
        }
        if self.logins.submitted.as_ref().is_some_and(|s| s.tab_id == tab_id) {
            self.logins.submitted = None;
        }
        if self.logins.offer.as_ref().is_some_and(|o| o.tab_id == tab_id) {
            self.logins.offer = None;
        }
        if self.logins.filling.as_ref().is_some_and(|(id, _, _)| *id == tab_id) {
            self.logins.filling = None;
        }
        if self.logins.filled.as_ref().is_some_and(|(id, _, _)| *id == tab_id) {
            self.logins.filled = None;
        }
    }

    /// Clear transient login state for `tab_id` whenever its origin changes.
    pub(crate) fn clear_logins_on_origin_change(&mut self, tab_id: u64) {
        let current = self.login_origin_of(tab_id);
        let same = |origin: &str| current.as_deref() == Some(origin);
        if self
            .logins
            .typed_in
            .as_ref()
            .is_some_and(|(id, origin)| *id == tab_id && !same(origin))
        {
            self.logins.typed_in = None;
        }
        if self
            .logins
            .reading
            .as_ref()
            .is_some_and(|(id, origin, _)| *id == tab_id && !same(origin))
        {
            self.logins.reading = None;
        }
        if self
            .logins
            .submitted
            .as_ref()
            .is_some_and(|s| s.tab_id == tab_id && !same(&s.login.origin))
        {
            self.logins.submitted = None;
        }
        if self
            .logins
            .offer
            .as_ref()
            .is_some_and(|o| o.tab_id == tab_id && !same(&o.login.origin))
        {
            self.logins.offer = None;
        }
        if self
            .logins
            .filling
            .as_ref()
            .is_some_and(|(id, login, _)| *id == tab_id && !same(&login.origin))
        {
            self.logins.filling = None;
        }
        if self
            .logins
            .filled
            .as_ref()
            .is_some_and(|(id, origin, _)| *id == tab_id && !same(origin))
        {
            self.logins.filled = None;
        }
    }

    pub(crate) fn poll_logins(&mut self) {
        self.poll_read_form();
        self.poll_submitted();
        self.poll_fill();
        let mut idx = 0;
        while idx < self.logins.saving.len() {
            match self.logins.saving[idx].1.try_recv() {
                Ok(result) => {
                    let (login, _) = self.logins.saving.remove(idx);
                    if self
                        .logins
                        .typed_in
                        .as_ref()
                        .is_some_and(|(_, origin)| origin == &login.origin)
                    {
                        self.logins.typed_in = None;
                    }
                    match result {
                        Ok(()) => {
                            if let Err(at) = self.logins.saved.binary_search(&login) {
                                self.logins.saved.insert(at, login);
                            }
                            self.push_toast(tr("Пароль сохранён", "Password saved"));
                        }
                        Err(error) => self.push_toast(tr!(
                            "Пароль не сохранён: {error}",
                            "The password was not saved: {error}"
                        )),
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.logins.saving.remove(idx);
                    self.push_toast(tr(
                        "Не удалось сохранить пароль",
                        "Could not save the password",
                    ));
                }
                Err(TryRecvError::Empty) => {
                    idx += 1;
                }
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
        let tab_id = *tab_id;
        let origin = origin.clone();
        self.logins.reading = None;
        if self
            .logins
            .typed_in
            .as_ref()
            .is_some_and(|(id, typed_origin)| *id == tab_id && typed_origin == &origin)
        {
            self.logins.typed_in = None;
        }
        let mut parts = form.splitn(3, '\n');
        if let (Some(from), Some(username), Some(password)) = (parts.next(), parts.next(), parts.next())
            && from == origin
            && !password.is_empty()
            && self.login_origin_of(tab_id).as_deref() == Some(origin.as_str())
        {
            let login = Login { origin, username: username.to_owned() };
            let now = Instant::now();
            self.logins.submitted =
                Some(Submitted { tab_id, login, password: password.to_owned(), since: now, checked: now, asks: None, saved: None });
        }
    }

    /// Offer to save once the page no longer asks for a password, which a failed sign-in does.
    fn poll_submitted(&mut self) {
        let Some((tab_id, expected_origin)) = self
            .logins
            .submitted
            .as_ref()
            .map(|s| (s.tab_id, s.login.origin.clone()))
        else {
            return;
        };
        let same_origin = self.login_origin_of(tab_id).as_deref() == Some(expected_origin.as_str());
        if !same_origin {
            self.logins.submitted = None;
            return;
        }

        let Some(submitted) = &mut self.logins.submitted else { return };
        if let Some(saved) = &submitted.saved {
            let before = match saved.try_recv() {
                Ok(before) => before,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            if let Some(Submitted { tab_id, login, password, .. }) = self.logins.submitted.take()
                && self.login_origin_of(tab_id).as_deref() == Some(login.origin.as_str())
                && before.as_ref() != Some(&password)
            {
                self.logins.offer = Some(LoginOffer { tab_id, login, password, update: before.is_some() });
            }
            return;
        }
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
        logins.reading.is_some()
            || logins.submitted.is_some()
            || !logins.saving.is_empty()
            || logins.filling.is_some()
            || logins.filled.is_some()
            || logins.showing.is_some()
    }

    /// Whether a password reveal request is currently in flight.
    pub fn is_showing_password(&self) -> bool {
        self.logins.showing.is_some()
    }

    pub fn login_offer(&self) -> Option<&LoginOffer> {
        self.logins.offer.as_ref().filter(|offer| self.active_tab_id == Some(offer.tab_id) || self.split_tab_id == Some(offer.tab_id))
    }

    pub fn answer_login_offer(&mut self, answer: LoginAnswer) {
        let Some((offer, profile)) = self.logins.offer.take().zip(self.session.as_ref()) else { return };
        if self
            .logins
            .typed_in
            .as_ref()
            .is_some_and(|(id, origin)| *id == offer.tab_id && origin == &offer.login.origin)
        {
            self.logins.typed_in = None;
        }
        match answer {
            LoginAnswer::Save => {
                let rx = profile.storage.save_login(offer.login.clone(), offer.password);
                self.logins.saving.push((offer.login, rx));
            }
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
            let tab_id = *tab_id;
            let origin = login.origin.clone();
            let same_page = self.login_origin_of(tab_id).as_ref() == Some(&origin);
            match password {
                Some(password) if same_page => {
                    let text = |text: &str| serde_json::Value::from(text).to_string();
                    let call = format!("fill({}, {}, {})", text(&origin), text(&login.username), text(&password));
                    self.logins.filled = self
                        .engine
                        .run_page_script(tab_id, script(&call))
                        .map(|rx| (tab_id, origin, rx));
                }
                Some(_) => {}
                None => self.push_toast(unreadable()),
            }
            self.logins.filling = None;
        }
        match self.logins.filled.as_ref().map(|(_, _, rx)| rx.try_recv()) {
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

    #[test]
    fn login_script_is_strict_and_checks_origin_before_querying_passwords() {
        let filled = script("fill(\"https://a.test\", \"u\", \"p\")");
        assert!(filled.contains("'use strict';"));
        assert!(
            !FORMS.contains("const passwords = [...document.querySelectorAll"),
            "must not query password fields at top level before origin check"
        );
        let fill_body = FORMS.split("const fill =").nth(1).expect("fill function");
        let origin_pos = fill_body
            .find("location.origin !== origin")
            .expect("origin guard");
        let query_pos = fill_body.find("findPasswords()").expect("findPasswords call");
        assert!(
            origin_pos < query_pos,
            "fill() must verify location.origin before querying password inputs"
        );
        assert!(fill_body.contains("!field.readOnly") && fill_body.contains("!password.readOnly"));
        assert!(FORMS.contains("getComputedStyle"));
    }

    #[test]
    fn login_state_handles_disconnected_saves_concurrent_saves_showing_and_navigation() {
        use std::sync::mpsc;
        use wooble_engine::StubEngine;
        use wooble_types::{KeyBinding, LangDiagnostic, MemoryPolicy, RequestInfo, RuleDecision, ScriptEngine, TabSnapshot, ThemeConfig};

        struct EmptyScript(ThemeConfig, MemoryPolicy);
        impl ScriptEngine for EmptyScript {
            fn reload(&mut self, _: &str) -> Result<(), Vec<LangDiagnostic>> { Ok(()) }
            fn source(&self) -> &str { "" }
            fn theme(&self) -> &ThemeConfig { &self.0 }
            fn memory_policy(&self) -> &MemoryPolicy { &self.1 }
            fn bindings(&self) -> &[KeyBinding] { &[] }
            fn rule_count(&self) -> usize { 0 }
            fn bytecode_bytes(&self) -> usize { 0 }
            fn eval_request(&self, _: &RequestInfo) -> (RuleDecision, Vec<wooble_types::Action>) {
                (RuleDecision::Allow, vec![])
            }
            fn eval_tab_open(&self, _: &TabSnapshot) -> Vec<wooble_types::Action> { vec![] }
            fn eval_tab_idle(&self, _: &TabSnapshot) -> Vec<wooble_types::Action> { vec![] }
        }

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!("wooble-logins-state-{stamp}.sqlite3"));
        let script = EmptyScript(ThemeConfig::default(), MemoryPolicy::default());
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));
        core.open_profile_at(&db_path);
        let tab = core.open_tab("https://bank.example/login", &script);

        // Disconnected saving channel clears busy flag and pushes toast.
        let login_dead = Login {
            origin: "https://bank.example".into(),
            username: "alice".into(),
        };
        let (tx_dead, rx_dead) = mpsc::channel();
        drop(tx_dead);
        core.logins.saving.push((login_dead, rx_dead));
        assert!(core.is_busy_with_logins());
        core.poll_logins();
        assert!(!core.is_busy_with_logins());
        assert!(!core.toasts.is_empty());

        // Two concurrent saves both complete and update saved list without overwriting each other.
        let l1 = Login { origin: "https://a.example".into(), username: "u1".into() };
        let l2 = Login { origin: "https://b.example".into(), username: "u2".into() };
        let (tx1, rx1) = mpsc::channel();
        let (tx2, rx2) = mpsc::channel();
        core.logins.saving.push((l1.clone(), rx1));
        core.logins.saving.push((l2.clone(), rx2));
        tx1.send(Ok(())).unwrap();
        core.poll_logins();
        assert!(core.logins.saved.contains(&l1));
        assert!(core.is_busy_with_logins());
        tx2.send(Ok(())).unwrap();
        core.poll_logins();
        assert!(core.logins.saved.contains(&l2));
        assert!(!core.is_busy_with_logins());

        // `showing` is reflected in both `is_showing_password` and `is_busy_with_logins`.
        assert!(!core.is_showing_password());
        let (tx_show, rx_show) = mpsc::channel();
        core.logins.showing = Some((l1.clone(), rx_show));
        assert!(core.is_showing_password());
        assert!(core.is_busy_with_logins());
        tx_show.send(Some("secret".into())).unwrap();
        assert_eq!(core.shown_password(), Some((l1, "secret".into())));
        assert!(!core.is_showing_password());
        assert!(!core.is_busy_with_logins());

        // Cross-origin navigation clears transient login state for the tab.
        let now = Instant::now();
        core.logins.typed_in = Some((tab, "https://bank.example".into()));
        let (_tx_read, rx_read) = mpsc::channel();
        core.logins.reading = Some((tab, "https://bank.example".into(), rx_read));
        core.logins.submitted = Some(Submitted {
            tab_id: tab,
            login: Login { origin: "https://bank.example".into(), username: "u".into() },
            password: "pw".into(),
            since: now,
            checked: now,
            asks: None,
            saved: None,
        });
        core.logins.offer = Some(LoginOffer {
            tab_id: tab,
            login: Login { origin: "https://bank.example".into(), username: "u".into() },
            password: "pw".into(),
            update: false,
        });
        core.navigate_tab(tab, "https://other.example/", &script);
        assert!(core.logins.typed_in.is_none());
        assert!(core.logins.reading.is_none());
        assert!(core.logins.submitted.is_none());
        assert!(core.logins.offer.is_none());

        // `poll_submitted` rejects offering if the tab moved to another origin even if a channel returned.
        let (tx_saved, rx_saved) = mpsc::channel();
        tx_saved.send(None).unwrap();
        core.logins.submitted = Some(Submitted {
            tab_id: tab,
            login: Login { origin: "https://bank.example".into(), username: "u".into() },
            password: "pw".into(),
            since: Instant::now(),
            checked: Instant::now(),
            asks: None,
            saved: Some(rx_saved),
        });
        core.poll_logins();
        assert!(core.logins.submitted.is_none());
        assert!(core.logins.offer.is_none());

        // `close_tab` clears login state for that tab.
        core.logins.typed_in = Some((tab, "https://other.example".into()));
        core.logins.offer = Some(LoginOffer {
            tab_id: tab,
            login: Login { origin: "https://other.example".into(), username: "u".into() },
            password: "pw".into(),
            update: false,
        });
        core.close_tab(tab);
        assert!(core.logins.typed_in.is_none());
        assert!(core.logins.offer.is_none());

        drop(core);
        for suffix in ["sqlite3", "sqlite3-wal", "sqlite3-shm"] {
            let _ = std::fs::remove_file(db_path.with_extension(suffix));
        }
    }
}
