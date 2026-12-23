//! User scripts / stylesheets per tab.

use super::*;

impl TabUserContent {
    pub(super) fn clear_registered(&mut self) {
        if let Some(manager) = &self.manager {
            for script in self.scripts.drain(..) {
                manager.remove_script(script);
            }
            for sheet in self.stylesheets.drain(..) {
                manager.remove_stylesheet(sheet);
            }
        } else {
            self.scripts.clear();
            self.stylesheets.clear();
        }
    }

    pub(super) fn sync_to_manager(&mut self, js_enabled: bool, cosmetic: Option<&CosmeticFilter>) {
        self.clear_registered();
        self.js_enabled = js_enabled;
        let Some(manager) = self.manager.clone() else {
            return;
        };
        let cosmetic_css = cosmetic.and_then(|filter| filter(&self.host));
        let blocking = cosmetic_css.is_some();
        if let Some(cosmetic_css) = cosmetic_css {
            let cosmetic_url = Url::parse("https://wooble.local/cosmetic.css")
                .expect("static cosmetic stylesheet url must parse");
            let sheet = Rc::new(UserStyleSheet::new(cosmetic_css, cosmetic_url));
            manager.add_stylesheet(sheet.clone());
            self.stylesheets.push(sheet);
        }
        if js_enabled {
            let observer = Rc::new(UserScript::from(include_str!("../observe.js").to_owned()));
            manager.add_script(observer.clone());
            self.scripts.push(observer);
            let svg_fix = Rc::new(UserScript::from(include_str!("../svg_fix.js").to_owned()));
            manager.add_script(svg_fix.clone());
            self.scripts.push(svg_fix);
            let animation_fix =
                Rc::new(UserScript::from(include_str!("../animation_fix.js").to_owned()));
            manager.add_script(animation_fix.clone());
            self.scripts.push(animation_fix);
            let google_search =
                Rc::new(UserScript::from(include_str!("../google_search.js").to_owned()));
            manager.add_script(google_search.clone());
            self.scripts.push(google_search);
            let is_youtube =
                self.host == "youtube.com" || self.host.ends_with(".youtube.com");
            if is_youtube {
                let youtube_theme_refresh = Rc::new(UserScript::from(
                    include_str!("../youtube_theme_refresh.js").to_owned(),
                ));
                manager.add_script(youtube_theme_refresh.clone());
                self.scripts.push(youtube_theme_refresh);
                let youtube_search =
                    Rc::new(UserScript::from(include_str!("../youtube_search.js").to_owned()));
                manager.add_script(youtube_search.clone());
                self.scripts.push(youtube_search);
                if blocking {
                    let youtube_ads =
                        Rc::new(UserScript::from(include_str!("../youtube_ads.js").to_owned()));
                    manager.add_script(youtube_ads.clone());
                    self.scripts.push(youtube_ads);
                }
            }
        }
        if js_enabled && let Some(ua) = &self.user_agent {
            let ua_json = serde_json::Value::String(ua.clone());
            let ua_script = format!(
                "(() => {{ const ua = {ua_json}; \
                 try {{ Object.defineProperty(Navigator.prototype, 'userAgent', {{ get: () => ua, configurable: true }}); }} catch (_) {{}} \
                 try {{ Object.defineProperty(navigator, 'userAgent', {{ get: () => ua, configurable: true }}); }} catch (_) {{}} \
                 }})();"
            );
            let script = Rc::new(UserScript::from(ua_script));
            manager.add_script(script.clone());
            self.scripts.push(script);
        }
        let base_url = Url::parse("https://wooble.local/user.css")
            .expect("static user stylesheet url must parse");
        for entry in &self.injections {
            match entry {
                PageInjection::Css(css) => {
                    let sheet = Rc::new(UserStyleSheet::new(css.clone(), base_url.clone()));
                    manager.add_stylesheet(sheet.clone());
                    self.stylesheets.push(sheet);
                    if js_enabled {
                        let source = serde_json::Value::String(css.clone());
                        let style_script = format!(
                            "(() => {{ const style = document.createElement('style'); \
                             style.dataset.woobleCss = '1'; style.textContent = {source}; \
                             (document.head || document.documentElement)?.appendChild(style); \
                             }})();"
                        );
                        let script = Rc::new(UserScript::from(style_script));
                        manager.add_script(script.clone());
                        self.scripts.push(script);
                    }
                }
                PageInjection::JavaScript(source) if js_enabled => {
                    let wrapped = format!(
                        "try {{ (() => {{\n{source}\n}})(); }} catch (error) {{ console.error(error); }}"
                    );
                    let script = Rc::new(UserScript::from(wrapped));
                    manager.add_script(script.clone());
                    self.scripts.push(script);
                }
                PageInjection::JavaScript(_) => {}
            }
        }
    }
}
