use super::*;
use crate::app::{AiProvider, Settings};
use crate::remote::piccc::{PicccAccount, PicccLoginResult, PicccModel};
use gpui_kit::VisualTestContext;

#[gpui_kit::test]
fn zh_cn_opens_piccc_onboarding_panel_while_other_locales_go_to_settings(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Locale("zh-CN"));
    f.run(cx, Cmd::AI(false));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::AI);
        assert!(!d.in_settings());
        assert!(d.piccc_available());
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("piccc-onboarding-card").is_some());
        assert!(ui.debug_bounds("piccc-onboarding-login").is_some());
        assert!(ui.debug_bounds("piccc-onboarding-manual").is_some());
    }

    // Switching away from zh-CN closes the zh-CN-only onboarding panel.
    f.run(cx, Cmd::Locale("en"));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert!(!d.piccc_available());
    });
    f.run(cx, Cmd::AI(false));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 2);
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("ai-provider-selector").is_none());
        assert!(ui.debug_bounds("piccc-custom-banner").is_none());
    }

    // zh-TW also does not expose domestic-only Piccc onboarding or promos.
    f.run(cx, Cmd::CloseSettings);
    f.run(cx, Cmd::Locale("zh-TW"));
    f.run(cx, Cmd::AI(false));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 2);
        assert!(!d.piccc_available());
    });
}

#[gpui_kit::test]
fn piccc_and_custom_configs_stay_isolated_and_persist_after_locale_switch(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Locale("zh-CN"));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.cfg.endpoint = "https://custom.example/v1".into();
            d.cfg.model = "my-custom-model".into();
            d.cfg.ai_provider = AiProvider::Custom;
            d.cfg.ai = true;
            d.finish_piccc_login(
                PicccLoginResult {
                    api_key: "pk_test_1234567890".into(),
                    key_prefix: "pk_test_1234…".into(),
                    account: Some(PicccAccount {
                        user_id: "u1".into(),
                        display_name: "皮可测试".into(),
                        available_credits: 88.5,
                        reserved_credits: 0.0,
                        tier_name: "标准".into(),
                    }),
                    models: vec![
                        PicccModel::fallback_default(),
                        PicccModel {
                            id: "deepseek-v4-pro".into(),
                            display_name: "DeepSeek V4 Pro".into(),
                            short_label: "DS V4 Pro".into(),
                            badge: String::new(),
                            is_special_offer: false,
                            supports_thinking: true,
                        },
                    ],
                },
                w,
                c,
            );
            assert!(d.using_piccc());
            assert!(d.cfg.ai);
            assert_eq!(d.cfg.piccc.model, "deepseek-v4.1-flash");
            assert_eq!(d.cfg.endpoint, "https://custom.example/v1");
            assert_eq!(d.cfg.model, "my-custom-model");
        });
    })
    .unwrap();

    // Switching UI to English keeps connected Piccc AI active without promos.
    f.run(cx, Cmd::Locale("en"));
    f.run(cx, Cmd::Settings(2));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.using_piccc());
        assert!(d.cfg.ai);
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("piccc-minimal-card").is_some());
        assert!(ui.debug_bounds("piccc-login-card").is_none());
    }

    // Switching back to Custom preserves Custom endpoint/model and Piccc model.
    f.run(cx, Cmd::Locale("zh-CN"));
    f.run(cx, Cmd::SetAiProvider(AiProvider::Custom));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.using_piccc());
        assert_eq!(d.active_ai_target().0, "https://custom.example/v1");
        assert_eq!(d.active_ai_target().1, "my-custom-model");
        assert_eq!(d.cfg.piccc.model, "deepseek-v4.1-flash");
    });

    // Welcome promo bar renders for custom users in zh-CN and dismiss persists.
    f.run(cx, Cmd::CloseSettings);
    f.run(cx, Cmd::AI(false));
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("piccc-welcome-promo").is_some());
    }
    f.run(cx, Cmd::DismissPicccPromo);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.cfg.dismissed_piccc_promo);
        let reloaded = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
        assert!(reloaded.dismissed_piccc_promo);
        assert_eq!(reloaded.piccc.key_prefix, "pk_test_1234…");
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("piccc-welcome-promo").is_none());
    }
}
