use super::*;
use crate::database::Database;

fn context() -> Context<'static> {
    Context::ephemeral(Settings::default())
}

#[test]
fn keyed_identifier_matches_an_independent_hmac_sha256_vector() {
    assert_eq!(
        super::codec::id(&[11; 32], PrivacyCategory::Phone, "13812345678", false),
        "8572D38E5CZG7QKM4KENANAVN4K0TZZT7GEWD1BMF61SQJVXCWD0"
    );
}

#[test]
fn deterministic_tokens_normalize_values_and_credentials_are_random() {
    let mut ctx = context();
    for (category, a, b) in [
        (PrivacyCategory::Phone, "+86 138 1234 5678", "13812345678"),
        (PrivacyCategory::Phone, "+86 10-12345678", "010-12345678"),
        (
            PrivacyCategory::Email,
            "Alice@Example.COM",
            "alice@example.com",
        ),
        (
            PrivacyCategory::BankCard,
            "4111 1111 1111 1111",
            "4111111111111111",
        ),
        (
            PrivacyCategory::Link,
            " https://example.test/a ",
            "https://example.test/a",
        ),
    ] {
        assert_eq!(
            ctx.token(category, a, false).unwrap(),
            ctx.token(category, b, false).unwrap()
        );
    }
    assert_ne!(
        ctx.token(PrivacyCategory::Password, "repeated", true)
            .unwrap(),
        ctx.token(PrivacyCategory::Password, "repeated", true)
            .unwrap()
    );
    let mut ctx = context();
    let first = ctx
        .protect("Phone: 13812345678\nPassword: Xk9#mP2q")
        .unwrap();
    assert_eq!(ctx.protect(&first).unwrap(), first);
    assert_eq!(
        restore(&first, &ctx.tokens),
        "Phone: 13812345678\nPassword: Xk9#mP2q"
    );
}

#[test]
fn collision_extends_identifier_without_overwriting_an_existing_value() {
    let mut ctx = context();
    let original = ctx
        .token(PrivacyCategory::Phone, "13812345678", false)
        .unwrap();
    ctx.tokens.insert(original.clone(), "13999999999".into());
    let extended = ctx
        .token(PrivacyCategory::Phone, "13812345678", false)
        .unwrap();
    assert_ne!(original, extended);
    assert_eq!(extended.len(), original.len() + 2);
    assert_eq!(ctx.tokens[&original], "13999999999");
}

#[test]
fn detects_credentials_structured_data_and_links_with_negative_fixtures() {
    for (text, category) in [
        ("初始密码\nXk9#mP2q", PrivacyCategory::Password),
        (
            "您的登录验证码为 482913，5 分钟内有效",
            PrivacyCategory::Code,
        ),
        ("482913 是您的验证码", PrivacyCategory::Code),
        ("Your verification code: ABCD12", PrivacyCategory::Code),
        (
            "-----BEGIN OPENSSH PRIVATE KEY-----\nYWJjZGVm\n-----END OPENSSH PRIVATE KEY-----",
            PrivacyCategory::PrivateKey,
        ),
        (
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\nYWJjZGVm\n-----END PGP PRIVATE KEY BLOCK-----",
            PrivacyCategory::PrivateKey,
        ),
        (
            "sk-abcdefghijklmnopqrstuvwxyz012345",
            PrivacyCategory::ApiKey,
        ),
        ("AKIAABCDEFGHIJKLMNOP", PrivacyCategory::ApiKey),
        (
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            PrivacyCategory::ApiKey,
        ),
        ("xoxb-1234567890-abcdefghij", PrivacyCategory::ApiKey),
        (
            "AIzaabcdefghijklmnopqrstuvwxyz123456789",
            PrivacyCategory::ApiKey,
        ),
        ("Authorization: Bearer secret-value", PrivacyCategory::Token),
        (
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnopqrstuvwxyz",
            PrivacyCategory::Token,
        ),
        (
            "Set-Cookie: session=private; Secure",
            PrivacyCategory::Cookie,
        ),
        ("Call +86 138 1234 5678", PrivacyCategory::Phone),
        ("电话：010-12345678", PrivacyCategory::Phone),
        ("电话：+86 10-12345678", PrivacyCategory::Phone),
        ("Mail Alice@Example.com", PrivacyCategory::Email),
        ("身份证 11010519491231002X", PrivacyCategory::IdCard),
        ("护照: E12345678", PrivacyCategory::Passport),
        ("Card: 4111 1111 1111 1111", PrivacyCategory::BankCard),
        ("Host: 192.168.0.1", PrivacyCategory::Ip),
        ("Host: 2001:db8::1", PrivacyCategory::Ip),
        ("账户: 123456AB", PrivacyCategory::Account),
        ("Account number 123456AB", PrivacyCategory::Account),
        ("地址：北京市朝阳区测试路88号", PrivacyCategory::Address),
        (
            "Login https://example.com/login?token=abc123",
            PrivacyCategory::Link,
        ),
        ("Open www.example.com/a", PrivacyCategory::Link),
        ("Open ftp://example.com/a", PrivacyCategory::Link),
    ] {
        let matches = detect(text, &Settings::default(), false);
        assert!(
            matches.iter().any(|found| found.category == category),
            "category {} missing",
            category.as_str()
        );
    }
    for text in [
        "忘记密码？点击下方按钮重置",
        "Password reset link",
        "Verification code required",
        "Open account settings",
        "验证码",
        "Version 1.2.3.4",
        "v1.2.3.4",
        "999.168.0.1",
        "110105194912310021",
        "Order 7992739871300000",
        "example.com",
        "截止时间：2026-12-31，金额 1,200.00",
    ] {
        assert!(
            detect(text, &Settings::default(), false).is_empty(),
            "unexpected detector match in negative fixture"
        );
    }
}

#[test]
fn overlap_prefers_credentials() {
    let settings = Settings::default();
    let matches = detect("Password: 13812345678", &settings, false);
    assert_eq!(matches.len(), 1);
    assert!(matches[0].credential);
    let matches = detect(
        "https://example.com/user@example.com",
        &Settings::default(),
        false,
    );
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].category, PrivacyCategory::Link);
}

#[test]
fn response_validation_is_exact_and_excerpt_boundaries_are_atomic() {
    let mut ctx = context();
    let source = ctx.protect("Call 13812345678").unwrap();
    ctx.mark_sent(&source);
    assert!(ctx.validate_response(&source).is_ok());
    assert!(ctx.validate_response("An omitted detail").is_ok());
    let unsent = ctx
        .token(PrivacyCategory::Email, "unsent@example.test", false)
        .unwrap();
    assert!(ctx.validate_response(&unsent).is_err());
    assert!(ctx.validate_response("⟦PHONE_0123456789⟧").is_err());
    assert!(ctx
        .validate_response(r#"{"title":"\u27e6PHONE_0123456789\u27e7"}"#)
        .is_err());
    assert!(validate_translation(&source, &source));
    assert!(!validate_translation(&source, "Call"));
    assert!(!validate_translation(&source, &format!("{source}{source}")));
    let altered = "⟦PHONE_0123 456789⟧";
    assert_eq!(restore(altered, &ctx.tokens), altered);
    let (range, _) = placeholders(&source).remove(0);
    assert_eq!(snap_boundary(&source, range.start + 4, false), range.start);
    assert_eq!(snap_boundary(&source, range.start + 4, true), range.end);
}

#[test]
fn custom_rules_are_bounded_and_diagnostics_do_not_echo_patterns() {
    let rule = PrivacyRule {
        kind: PrivacyRuleKind::Literal,
        pattern: "北极星项目".into(),
        category: PrivacyCategory::Custom,
    };
    let mut ctx = Context::ephemeral(Settings {
        custom_rules: vec![
            rule,
            PrivacyRule {
                kind: PrivacyRuleKind::Regex,
                pattern: "项目-[0-9]+".into(),
                category: PrivacyCategory::Custom,
            },
        ],
        ..Settings::default()
    });
    let protected = ctx.protect("讨论北极星项目-123 和项目-456").unwrap();
    assert!(!protected.contains("北极星项目"));
    let tokens = codec::placeholders(&protected);
    assert_eq!(tokens.len(), 2);
    assert_eq!(&protected[tokens[0].0.end..tokens[1].0.start], " 和");
    assert_eq!(tokens[1].0.end, protected.len());
    assert_eq!(
        restore(&protected, &ctx.tokens),
        "讨论北极星项目-123 和项目-456"
    );
    let invalid = PrivacyRule {
        kind: PrivacyRuleKind::Regex,
        pattern: "private-value[".into(),
        category: PrivacyCategory::Custom,
    };
    let error = validate_rules(&[invalid]).unwrap_err().to_string();
    assert!(!error.contains("private-value"));
    let huge = PrivacyRule {
        kind: PrivacyRuleKind::Regex,
        pattern: "a{100000000}".into(),
        category: PrivacyCategory::Custom,
    };
    assert!(validate_rules(&[huge]).is_err());
}

#[test]
fn secret_is_lazy_local_and_stable_across_database_reopens() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mail.db");
    let db = Database::open(&path).unwrap();
    db.with_connection(|db| {
        assert_eq!(
            db.query_row("SELECT count(*) FROM email_ai_privacy_secret", [], |row| {
                row.get::<_, u32>(0)
            })?,
            0
        );
        Ok(())
    })
    .unwrap();
    let first = Context::persistent(Settings::default(), &db)
        .unwrap()
        .protect("13812345678")
        .unwrap();
    drop(db);
    let db = Database::open(&path).unwrap();
    let second = Context::persistent(Settings::default(), &db)
        .unwrap()
        .protect("13812345678")
        .unwrap();
    assert_eq!(first, second);
    let mut disabled = Context::persistent(
        Settings {
            enabled: false,
            ..Settings::default()
        },
        &db,
    )
    .unwrap();
    assert_eq!(
        disabled.protect("Password: private-value").unwrap(),
        "Password: private-value"
    );
    assert!(disabled.tokens.is_empty());
}
