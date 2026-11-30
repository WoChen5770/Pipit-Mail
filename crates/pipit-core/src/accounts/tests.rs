use super::*;
use crate::{config::DataPaths, provider::TlsMode, secrets::MemorySecretStore};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
};
use url::Url;

fn fixture() -> (tempfile::TempDir, Accounts) {
    let directory = tempfile::tempdir().unwrap();
    let paths = DataPaths::initialize(directory.path()).unwrap();
    let database = Arc::new(Database::open(&paths.database).unwrap());
    let blobs = BlobStore::new(paths, database.clone());
    let accounts = Accounts::new(database, blobs, Arc::new(MemorySecretStore::default())).unwrap();
    (directory, accounts)
}

fn draft(email: &str, profile: SetupProfileId) -> AccountDraft {
    let (_, domain) = normalize_email(email).unwrap();
    let definition = profile.for_domain(&domain).unwrap();
    AccountDraft {
        profile: Some(profile),
        settings: AccountSettings {
            display_name: String::new(),
            email: email.into(),
            username: String::new(),
            provider: definition.provider,
            auth_type: definition.sign_in[0].auth_type,
            imap: definition.imap,
            smtp: definition.smtp,
            auto_saves_sent: false,
            sync_window_days: 90,
            color: "#286557".into(),
            enabled: false,
            muted: false,
        },
    }
}

#[tokio::test]
async fn microsoft_profiles_use_distinct_pairs_and_preserve_existing_pairs() {
    let (_directory, accounts) = fixture();
    let (_, personal) = accounts
        .prepare(None, draft("Name+tag@MSN.COM", SetupProfileId::OutlookCom))
        .unwrap();
    assert_eq!(personal.email, "Name+tag@msn.com");
    assert_eq!(personal.username, personal.email);
    assert_eq!(personal.display_name, personal.email);
    assert_eq!(personal.smtp.host, "smtp-mail.outlook.com");
    let (_, organization) = accounts
        .prepare(
            None,
            draft("name@work.example", SetupProfileId::Microsoft365),
        )
        .unwrap();
    assert_eq!(organization.smtp.host, "smtp.office365.com");
    let mut unreviewed = draft("name@outlook.com", SetupProfileId::OutlookCom);
    unreviewed.settings.smtp = organization.smtp.clone();
    assert!(accounts.prepare(None, unreviewed).is_err());
    let mut password = draft("name@outlook.com", SetupProfileId::OutlookCom);
    password.settings.auth_type = AuthType::Password;
    assert!(accounts.prepare(None, password).is_err());

    // Older Outlook.com accounts used the Microsoft 365 SMTP endpoint.
    let mut legacy = personal.clone();
    legacy.smtp = organization.smtp;
    legacy.email = "Name+tag@MSN.COM".into();
    legacy.username.clone_from(&legacy.email);
    for settings in [personal, legacy] {
        let account = accounts
            .persist(None, settings.clone(), None, None)
            .await
            .unwrap();
        let edit = AccountDraft {
            settings: account.settings.clone(),
            profile: None,
        };
        let (_, validated) = accounts.prepare(Some(&account.id), edit).unwrap();
        assert_eq!(validated, settings);

        let mut modified = AccountDraft {
            settings,
            profile: None,
        };
        modified.settings.smtp.host = "smtp.unreviewed.example".into();
        assert!(accounts.prepare(Some(&account.id), modified).is_err());
    }
}

#[test]
fn gmail_can_use_either_sign_in_and_icloud_accepts_a_login_override() {
    let (_directory, accounts) = fixture();
    let mut gmail = draft("name@googlemail.com", SetupProfileId::Gmail);
    gmail.settings.auth_type = AuthType::Password;
    assert!(accounts.prepare(None, gmail).is_ok());
    let mut icloud = draft("alias@me.com", SetupProfileId::Icloud);
    icloud.settings.username = "primary@icloud.com".into();
    let (_, settings) = accounts.prepare(None, icloud).unwrap();
    assert_eq!(settings.username, "primary@icloud.com");
}

#[tokio::test]
async fn oauth_retry_uses_a_token_already_refreshed_by_another_operation() {
    let (_directory, accounts) = fixture();
    let (_, settings) = accounts
        .prepare(None, draft("mailbox@msn.com", SetupProfileId::OutlookCom))
        .unwrap();
    let token = serde_json::from_value(serde_json::json!({
        "access_token": "new-fixture-token",
        "refresh_token": "fixture-refresh-token",
        "expires_at": chrono::Utc::now().timestamp() + 3600,
        "client_id": "fixture-client-id"
    }))
    .unwrap();
    let account = accounts
        .persist(None, settings, Some(&Credential::Oauth2(token)), None)
        .await
        .unwrap();
    let secret = accounts
        .refresh_after_rejection(&account, &Secret::new("previous-fixture-token".into()))
        .await
        .unwrap();
    assert_eq!(secret.expose(), "new-fixture-token");
    assert_eq!(
        accounts.get(&account.id).unwrap().auth_state,
        AuthState::Ready
    );
}

#[tokio::test]
async fn missing_oauth_credential_marks_the_account_for_reauthorization() {
    let (_directory, accounts) = fixture();
    let (_, settings) = accounts
        .prepare(None, draft("mailbox@msn.com", SetupProfileId::OutlookCom))
        .unwrap();
    let account = accounts.persist(None, settings, None, None).await.unwrap();
    assert!(matches!(
        accounts.auth_secret(&account).await,
        Err(CoreError::ReauthorizationRequired(_))
    ));
    assert_eq!(
        accounts.get(&account.id).unwrap().auth_state,
        AuthState::ReauthRequired
    );
}

#[derive(Clone, Copy)]
enum EndAuthorization {
    Cancel,
    Deny,
    Timeout,
}

#[tokio::test]
async fn cancellation_denial_and_timeout_retire_the_listener_and_leave_no_account() {
    let (_directory, accounts) = fixture();
    for end in [
        EndAuthorization::Cancel,
        EndAuthorization::Deny,
        EndAuthorization::Timeout,
    ] {
        let draft = draft("name@outlook.com", SetupProfileId::OutlookCom);
        let attempt = accounts.begin_authorization().unwrap();
        let (started, opened) = oneshot::channel();
        let authorize = accounts.authorize(None, draft, "test-client-id", None, attempt, |url| {
            started.send(Url::parse(url).unwrap()).unwrap();
            Ok(())
        });
        let interact = async {
            let url = opened.await.unwrap();
            assert!(accounts.begin_authorization().is_err());
            let get = |key| {
                url.query_pairs()
                    .find_map(|(name, value)| (key == name).then_some(value))
            };
            let redirect = Url::parse(&get("redirect_uri").unwrap()).unwrap();
            let state = get("state").unwrap();
            assert_eq!(get("login_hint").unwrap(), "name@outlook.com");
            let scope = get("scope").unwrap();
            assert!(
                scope.contains("IMAP.AccessAsUser.All")
                    && scope.contains("SMTP.Send")
                    && scope.contains("offline_access")
            );
            let port = redirect.port().unwrap();
            match end {
                EndAuthorization::Cancel => {
                    assert!(accounts.cancel_authorization(attempt).unwrap());
                }
                EndAuthorization::Deny => {
                    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    stream.write_all(format!("GET /callback?error=access_denied&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes()).await.unwrap();
                    let mut reply = Vec::new();
                    stream.read_to_end(&mut reply).await.unwrap();
                    assert!(reply.starts_with(b"HTTP/1.1 200 OK"));
                }
                EndAuthorization::Timeout => {
                    tokio::time::pause();
                    tokio::time::advance(std::time::Duration::from_secs(181)).await;
                }
            }
            port
        };
        let (result, port) = tokio::join!(authorize, interact);
        if matches!(end, EndAuthorization::Timeout) {
            tokio::time::resume();
        }
        let error = result.unwrap_err();
        assert!(matches!(error, CoreError::Authentication(_)));
        let expected = match end {
            EndAuthorization::Cancel => "已取消",
            EndAuthorization::Deny => "拒绝",
            EndAuthorization::Timeout => "超时",
        };
        assert!(error.to_string().contains(expected), "{error}");
        assert!(accounts.list().unwrap().is_empty());
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        assert!(!accounts.cancel_authorization(attempt).unwrap());
    }
}

#[tokio::test]
async fn a_cancelled_reservation_cannot_open_a_browser_or_commit() {
    let (_directory, accounts) = fixture();
    let attempt = accounts.begin_authorization().unwrap();
    assert!(accounts.cancel_authorization(attempt).unwrap());
    let draft = draft("name@gmail.com", SetupProfileId::Gmail);
    let result = accounts
        .authorize(None, draft, "test-client-id", None, attempt, |_| {
            panic!("cancelled attempt opened a browser");
        })
        .await;
    assert!(result.is_err());
    assert!(accounts.authorizations.commit(attempt).is_err());
    assert!(accounts.list().unwrap().is_empty());
}

#[tokio::test]
async fn failed_manual_smtp_verification_identifies_the_protocol_and_saves_nothing() {
    let (_directory, accounts) = fixture();
    let smtp = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let imap = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let mut draft = draft("name@yahoo.com", SetupProfileId::Yahoo);
    draft.profile = None;
    draft.settings.smtp = Endpoint::new(
        "127.0.0.1",
        smtp.local_addr().unwrap().port(),
        TlsMode::Starttls,
    );
    draft.settings.imap =
        Endpoint::new("127.0.0.1", imap.local_addr().unwrap().port(), TlsMode::Tls);
    let reject = async {
        let (mut stream, _) = smtp.accept().await.unwrap();
        stream
            .write_all(b"421 Service unavailable\r\n")
            .await
            .unwrap();
    };
    let save = accounts.save(None, draft, Some(Secret::new("fixture".into())));
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(save, reject)
    })
    .await
    .unwrap();
    assert!(result.unwrap_err().to_string().contains("SMTP"));
    assert!(accounts.list().unwrap().is_empty());
}
