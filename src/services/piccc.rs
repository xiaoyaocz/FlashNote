use super::*;
use crate::{app::AiProvider, remote::piccc};

const REFRESH_TTL: Duration = Duration::from_secs(60);

impl Desk {
    /// Piccc AI (domestic site picccai.cn) onboarding and promo surfaces are
    /// exposed exclusively to Simplified Chinese users.
    pub fn piccc_available(&self) -> bool {
        self.cfg.locale == "zh-CN"
    }

    pub fn using_piccc(&self) -> bool {
        self.cfg.ai_provider == AiProvider::Piccc
    }

    pub fn piccc_connected(&self) -> bool {
        self.using_piccc() && !self.cfg.piccc.key_prefix.is_empty() && !self.piccc.missing_secret
    }

    /// Returns `(endpoint, model, windows_credential_name)` for the currently
    /// active AI provider, keeping Custom and Piccc credentials isolated.
    pub fn active_ai_target(&self) -> (String, String, String) {
        if self.using_piccc() {
            let model = if self.cfg.piccc.model.trim().is_empty() {
                piccc::DEFAULT_MODEL.to_owned()
            } else {
                self.cfg.piccc.model.trim().to_owned()
            };
            (
                piccc::API_BASE.to_owned(),
                model,
                credential("AI-Piccc", piccc::API_BASE, ""),
            )
        } else {
            let endpoint = self.cfg.endpoint.clone();
            let model = self.cfg.model.clone();
            let secret = credential("AI", &endpoint, "");
            (endpoint, model, secret)
        }
    }

    pub fn active_ai_display_model(&self) -> String {
        if self.using_piccc() {
            let current = if self.cfg.piccc.model.trim().is_empty() {
                piccc::DEFAULT_MODEL
            } else {
                self.cfg.piccc.model.trim()
            };
            if let Some(m) = self.piccc.models.iter().find(|m| m.id == current) {
                if !m.short_label.trim().is_empty() {
                    return m.short_label.clone();
                }
                if !m.display_name.trim().is_empty() {
                    return m.display_name.clone();
                }
            }
            if current == piccc::DEFAULT_MODEL {
                return "DeepSeek V4.1 Flash".into();
            }
            if current == "deepseek-v4-pro" {
                return "DeepSeek V4 Pro".into();
            }
            return current.to_owned();
        }
        self.cfg.model.clone()
    }

    pub fn set_ai_provider(&mut self, provider: AiProvider, _w: &mut Window, _c: &mut Context<Self>) {
        if self.cfg.ai_provider == provider {
            return;
        }
        self.reset_ai();
        self.cfg.ai_provider = provider;
        match provider {
            AiProvider::Piccc => {
                if !self.cfg.piccc.key_prefix.is_empty() {
                    if self.cfg.piccc.model.trim().is_empty() {
                        self.cfg.piccc.model = piccc::DEFAULT_MODEL.to_owned();
                    }
                    self.cfg.ai = true;
                    self.piccc_refresh(false);
                } else {
                    self.cfg.ai = false;
                }
            }
            AiProvider::Custom => {
                self.cfg.ai = !self.cfg.model.trim().is_empty();
            }
        }
        self.save_cfg();
    }

    pub fn piccc_start_login(&mut self, _w: &mut Window, c: &mut Context<Self>) {
        if !self.piccc_available() {
            return;
        }
        self.piccc.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        self.piccc.cancel = cancel.clone();
        self.piccc.signing_in = true;
        self.piccc.user_code.clear();
        self.piccc.verification_uri.clear();
        self.piccc.auth_error.clear();
        let tx = self.sender.clone();
        let tx_ready = tx.clone();
        let cancel_job = cancel.clone();
        c.notify();

        platform::spawn_piccc_auth(move || {
            let result = piccc::run_device_login(
                piccc::API_BASE,
                piccc::WEB_ORIGIN,
                &cancel_job,
                move |init| {
                    let user_code = init.user_code;
                    let uri = init.verification_uri;
                    tx_ready.post(move |d, _, c| {
                        if !Arc::ptr_eq(&d.piccc.cancel, &cancel) || d.piccc.cancel.load(Ordering::Acquire) {
                            return;
                        }
                        d.piccc.user_code = user_code;
                        d.piccc.verification_uri = uri.clone();
                        c.open_url(&uri);
                        d.info("已打开浏览器，请在皮可 AI 页面完成登录授权");
                        c.notify();
                    });
                },
            );
            tx.post(move |d, w, c| {
                if !Arc::ptr_eq(&d.piccc.cancel, &cancel_job) {
                    return;
                }
                d.piccc.signing_in = false;
                match result {
                    Ok(res) => d.finish_piccc_login(res, w, c),
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if !cancel_job.load(Ordering::Acquire) {
                            d.piccc.auth_error = msg.clone();
                            d.warn(msg);
                        } else {
                            d.info("已取消皮可 AI 登录");
                        }
                        c.notify();
                    }
                }
            });
        });
    }

    pub(crate) fn finish_piccc_login(
        &mut self,
        res: piccc::PicccLoginResult,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        #[cfg(not(test))]
        if let Err(e) = platform::set_secret(&credential("AI-Piccc", piccc::API_BASE, ""), &res.api_key) {
            self.piccc.auth_error = format!("保存皮可 AI 密钥失败 · {e:#}");
            self.warn(self.piccc.auth_error.clone());
            return;
        }
        let chosen_model = if !self.cfg.piccc.model.trim().is_empty()
            && res.models.iter().any(|m| m.id == self.cfg.piccc.model)
        {
            self.cfg.piccc.model.clone()
        } else {
            res.models
                .first()
                .map(|m| m.id.clone())
                .unwrap_or_else(|| piccc::DEFAULT_MODEL.to_owned())
        };
        let was_onboarding = self.panel == Panel::AI && !self.cfg.ai;
        self.cfg.ai_provider = AiProvider::Piccc;
        self.cfg.ai = true;
        self.cfg.piccc.model = chosen_model;
        self.cfg.piccc.key_prefix = res.key_prefix;
        if let Some(acc) = &res.account {
            self.cfg.piccc.display_name = acc.display_name.clone();
        }
        self.piccc.account = res.account;
        self.piccc.models = res.models;
        self.piccc.last_refresh = Some(Instant::now());
        self.piccc.missing_secret = false;
        self.piccc.auth_error.clear();
        self.piccc.user_code.clear();
        self.piccc.verification_uri.clear();
        self.reset_ai();
        self.save_cfg();
        if was_onboarding {
            let _ = self.ai_open(false, w, c);
        }
        self.announce("已成功接入皮可 AI，现可享受 DeepSeek 8 折优惠");
        c.notify();
    }

    pub fn piccc_cancel_login(&mut self) {
        self.piccc.cancel.store(true, Ordering::Release);
        self.piccc.signing_in = false;
        self.piccc.user_code.clear();
        self.piccc.verification_uri.clear();
        self.piccc.auth_error.clear();
        self.info("已取消皮可 AI 登录");
    }

    pub fn piccc_refresh(&mut self, force: bool) {
        if !self.using_piccc() || self.cfg.piccc.key_prefix.is_empty() || self.piccc.refreshing {
            return;
        }
        if !force
            && self
                .piccc
                .last_refresh
                .is_some_and(|t| t.elapsed() < REFRESH_TTL)
        {
            return;
        }
        #[cfg(test)]
        {
            let _ = force;
        }
        #[cfg(not(test))]
        {
            let secret_name = credential("AI-Piccc", piccc::API_BASE, "");
            let Ok(key) = platform::get_secret(&secret_name) else {
                self.piccc.missing_secret = true;
                return;
            };
            if key.trim().is_empty() {
                self.piccc.missing_secret = true;
                return;
            }
            self.piccc.missing_secret = false;
            self.piccc.refreshing = true;
            let tx = self.sender.clone();
            platform::schedule(move || {
                let result = piccc::refresh_profile(piccc::API_BASE, &key);
                tx.post(move |d, _, c| {
                    d.piccc.refreshing = false;
                    match result {
                        Ok((account, models)) => {
                            d.cfg.piccc.display_name = account.display_name.clone();
                            d.piccc.account = Some(account);
                            d.piccc.models = models;
                            d.piccc.last_refresh = Some(Instant::now());
                            d.piccc.missing_secret = false;
                            d.save_cfg();
                            if force {
                                d.info("已刷新皮可 AI 账户余额");
                            }
                        }
                        Err(e) => {
                            if force {
                                d.warn(format!("{e:#}"));
                            }
                        }
                    }
                    c.notify();
                });
            });
        }
    }

    pub fn piccc_select_model(&mut self, model: String, w: &mut Window, c: &mut Context<Self>) {
        let model = model.trim().to_owned();
        if model.is_empty() || self.cfg.piccc.model == model {
            return;
        }
        let was_open = self.panel == Panel::AI;
        self.cfg.piccc.model = model;
        self.reset_ai();
        self.save_cfg();
        if was_open && self.cfg.ai {
            let _ = self.ai_open(false, w, c);
        }
        self.info(format!("已切换模型为 {}", self.active_ai_display_model()));
    }

    pub fn piccc_logout(&mut self) {
        self.piccc.cancel.store(true, Ordering::Release);
        let secret_name = credential("AI-Piccc", piccc::API_BASE, "");
        #[cfg(not(test))]
        {
            if let Ok(key) = platform::get_secret(&secret_name)
                && !key.trim().is_empty()
            {
                std::thread::spawn(move || piccc::revoke_self(piccc::API_BASE, &key));
            }
            let _ = platform::set_secret(&secret_name, "");
        }
        #[cfg(test)]
        let _ = secret_name;
        self.cfg.piccc = Default::default();
        self.cfg.ai = false;
        self.piccc = Default::default();
        self.reset_ai();
        self.save_cfg();
        self.announce("已退出皮可 AI 并清除本机密钥");
    }
}
