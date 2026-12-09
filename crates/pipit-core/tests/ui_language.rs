use pipit_core::{
    config::{Preferences, UiLanguage},
    error::IpcError,
    i18n, setup, CoreError,
};

#[test]
fn english_mode_localizes_ipc_errors_and_account_setup() {
    assert_eq!(i18n::current_language(), UiLanguage::ZhCn);
    i18n::set_language(UiLanguage::En);

    let preferences = Preferences {
        draft_autosave_interval_seconds: Some(0),
        ..Preferences::default()
    };
    let error = IpcError::from(preferences.validate_draft_interval().unwrap_err());
    assert_eq!(error.code, "invalid_input");
    assert_eq!(error.message, "Choose a valid draft autosave interval");

    let error = IpcError::from(CoreError::from(std::io::Error::other("disk failure")));
    assert_eq!(error.code, "storage");
    assert_eq!(
        error.message,
        "Could not read or write local data: disk failure"
    );

    let profile = setup::match_email_setup("mail@icloud.com")
        .unwrap()
        .profile
        .unwrap();
    assert_eq!(profile.name, "iCloud Mail");
    assert_eq!(profile.sign_in[0].label, "App-Specific Password");
    assert!(profile.sign_in[0].help_url.contains("/en-us/"));
    assert_eq!(profile.localized.zh_cn.name, "iCloud 邮件");

    i18n::set_language(UiLanguage::ZhCn);
    assert_eq!(
        preferences
            .validate_draft_interval()
            .unwrap_err()
            .to_string(),
        "请选择有效的草稿定时间隔"
    );
}
