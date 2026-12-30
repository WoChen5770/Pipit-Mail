use super::*;
use crate::database::Database;
use rusqlite::params;

#[test]
fn privacy_defaults_on_for_new_and_upgraded_profiles_and_disable_requires_confirmation() {
    let (temp, secrets, ai) = fixture();
    let initial = ai.settings().unwrap();
    assert!(initial.privacy_mode);
    assert!(ai
        .select_privacy(PrivacySelection {
            privacy_mode: false,
            confirmed: false
        })
        .is_err());
    assert!(ai.settings().unwrap().privacy_mode);
    let disabled = ai
        .select_privacy(PrivacySelection {
            privacy_mode: false,
            confirmed: true,
        })
        .unwrap();
    assert_both_versions_changed(&initial, &disabled);
    let reopened = EmailAi::open(temp.path().join(SETTINGS_FILE), secrets.clone()).unwrap();
    assert!(!reopened.settings().unwrap().privacy_mode);
    let enabled = reopened
        .select_privacy(PrivacySelection {
            privacy_mode: true,
            confirmed: false,
        })
        .unwrap();
    assert_both_versions_changed(&disabled, &enabled);
    let path = temp.path().join(SETTINGS_FILE);
    let legacy: String = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("privacy_mode ="))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&path, legacy).unwrap();
    let upgraded = EmailAi::open(path, secrets).unwrap().settings().unwrap();
    assert!(upgraded.privacy_mode);
    let public = serde_json::to_value(upgraded).unwrap();
    assert!(public.get("secret").is_none() && public.get("tokens").is_none());
}

#[test]
fn privacy_rule_validation_is_atomic_and_changes_invalidate_both_versions() {
    let (temp, _, ai) = fixture();
    let before = ai.settings().unwrap();
    let good = PrivacyRule {
        kind: PrivacyRuleKind::Literal,
        pattern: "北极星项目".into(),
        category: PrivacyCategory::Custom,
    };
    let saved = ai
        .save_privacy_rules(PrivacyRulesSelection {
            custom_rules: vec![good.clone()],
        })
        .unwrap();
    assert_both_versions_changed(&before, &saved);
    let bytes = fs::read(temp.path().join(SETTINGS_FILE)).unwrap();
    let invalid = PrivacyRule {
        kind: PrivacyRuleKind::Regex,
        pattern: "private-project[".into(),
        category: PrivacyCategory::Custom,
    };
    let error = ai
        .save_privacy_rules(PrivacyRulesSelection {
            custom_rules: vec![invalid],
        })
        .unwrap_err();
    assert!(!error.to_string().contains("private-project"));
    assert_eq!(fs::read(temp.path().join(SETTINGS_FILE)).unwrap(), bytes);
    assert_eq!(
        ai.settings().unwrap().custom_rules.as_slice(),
        std::slice::from_ref(&good)
    );
    let changed = ai
        .save_privacy_rules(PrivacyRulesSelection {
            custom_rules: vec![],
        })
        .unwrap();
    assert_both_versions_changed(&saved, &changed);
}

fn private_mail(raw: &[u8]) -> (tempfile::TempDir, Arc<MailSync>, String) {
    let (temp, mail, id) = cached_mail(raw);
    mail.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role) SELECT 'inbox',account_id,'INBOX','inbox' FROM messages WHERE id=?1", [&id])?;
        db.execute("INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid) VALUES(?1,'inbox',1,1)", [&id])?;
        db.execute("UPDATE messages SET date=unixepoch(),is_arrival=0 WHERE id=?1", [&id])?;
        Ok(())
    }).unwrap();
    (temp, mail, id)
}

fn no_deadline(title: String) -> EmailSummary {
    EmailSummary {
        category: DigestCategory::Notification,
        title,
        details: None,
        deadline_date: None,
        deadline_at: None,
        source_excerpted: false,
    }
}

fn today() -> SummaryFilter {
    SummaryFilter {
        window: SummaryWindow::Today,
        unread_only: false,
        account_id: None,
    }
}

async fn reply_service(
    reply: impl FnOnce(&CapturedRequest) -> String + Send + 'static,
) -> (
    String,
    oneshot::Receiver<CapturedRequest>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (send, receive) = oneshot::channel();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_mock_request(&mut socket).await;
        let body = reply(&request);
        let _ = send.send(request);
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (format!("http://{address}/v1"), receive, task)
}

fn model_input(request: &CapturedRequest) -> serde_json::Value {
    serde_json::from_str(request.body["messages"][1]["content"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn translation_protects_table_password_and_multinode_private_key_and_restores_layout() {
    let (_temp, _, ai) = fixture();
    let raw = concat!(
        "Subject: Call 13812345678\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
        "<table><tr><td>初始密码</td><td>Xk9#mP2q</td></tr></table>",
        "<p>-----BEGIN OPENSSH PRIVATE KEY-----<br>YWJjZGVmZ2hpamts<br>-----END OPENSSH PRIVATE KEY-----</p>",
        "<p>Open https://example.com/login?token=abc123</p>",
    );
    let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
    let (endpoint, captured, server) =
        reply_service(|request| completion(&model_input(request).to_string())).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let settings = ai.select_features(selection(true, false)).unwrap();
    let result = ai
        .generate(
            &mail,
            &id,
            EmailAiAction::Translate,
            &settings.translation_version,
        )
        .await
        .unwrap();
    let request = captured.await.unwrap();
    let input = model_input(&request).to_string();
    for value in [
        "13812345678",
        "Xk9#mP2q",
        "YWJjZGVmZ2hpamts",
        "BEGIN OPENSSH",
        "END OPENSSH",
        "https://example.com",
    ] {
        assert!(
            !input.contains(value),
            "sensitive value reached a translation batch"
        );
    }
    assert!(
        input.contains("PASSWORD_")
            && input.contains("PRIVATE_KEY_")
            && input.contains("PHONE_")
            && input.contains("LINK_")
    );
    let EmailAiOutput::Translation {
        translated_subject,
        body_edits,
    } = result.output
    else {
        panic!("translation output expected")
    };
    assert_eq!(translated_subject.as_deref(), Some("Call 13812345678"));
    assert!(body_edits
        .iter()
        .any(|edit| edit.source == "Xk9#mP2q" && edit.text == "Xk9#mP2q"));
    for edit in body_edits {
        assert_eq!(edit.source, edit.text);
    }
    mail.database
        .with_connection(|db| {
            assert_eq!(
                db.query_row("SELECT count(*) FROM email_ai_privacy_tokens", [], |row| {
                    row.get::<_, u32>(0)
                })?,
                0
            );
            Ok(())
        })
        .unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn translation_rejects_changed_placeholders_before_emitting_edits() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = cached_mail(b"Subject: Call 13812345678\r\n\r\nReadable body");
    let (endpoint, captured, server) = reply_service(|request| {
        let mut input = model_input(request);
        input[0] = serde_json::json!("Call");
        completion(&input.to_string())
    })
    .await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    ai.select_translation_service(TranslationService::AiModel)
        .unwrap();
    let settings = ai.select_features(selection(true, false)).unwrap();
    let mut updates = 0;
    let result = ai
        .generate_with_progress(
            &mail,
            &id,
            EmailAiAction::Translate,
            &settings.translation_version,
            |_| {
                updates += 1;
                Ok(())
            },
        )
        .await;
    assert!(matches!(result, Err(CoreError::Network(_))));
    assert_eq!(updates, 0);
    assert!(!result.unwrap_err().to_string().contains("13812345678"));
    captured.await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn privacy_toggle_discards_inflight_translation_and_summary() {
    for action in [EmailAiAction::Translate, EmailAiAction::Summarize] {
        let (_temp, _, ai) = fixture();
        let (_mail_temp, mail, id) = cached_mail(b"Subject: Subject\r\n\r\nBody");
        let (release, gate) = oneshot::channel();
        let output = if action == EmailAiAction::Translate {
            r#"["Subject","Body"]"#
        } else {
            r#"{"category":"other","title":"Result","details":null,"deadline_excerpt":null}"#
        };
        let (endpoint, captured, server) = mock_service(
            "200 OK",
            completion(output),
            "",
            async move {
                let _ = gate.await;
            },
            true,
        )
        .await;
        ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
            .unwrap();
        ai.select_translation_service(TranslationService::AiModel)
            .unwrap();
        let settings = ai.select_features(selection(true, true)).unwrap();
        let version = if action == EmailAiAction::Translate {
            settings.translation_version
        } else {
            settings.summarization_version
        };
        let (send, mut updates) = mpsc::unbounded_channel();
        let run = {
            let (ai, mail, id) = (ai.clone(), mail.clone(), id.clone());
            tokio::spawn(async move {
                ai.generate_with_progress(&mail, &id, action, &version, |update| {
                    let _ = send.send(update);
                    Ok(())
                })
                .await
            })
        };
        captured.await.unwrap();
        ai.select_privacy(PrivacySelection {
            privacy_mode: false,
            confirmed: true,
        })
        .unwrap();
        let _ = release.send(());
        assert!(run.await.unwrap().is_err());
        assert!(updates.try_recv().is_err());
        assert!(ai.get_digest(&mail, &id).unwrap().is_none());
        server.await.unwrap();
    }
}

#[test]
fn digest_tokens_restore_after_restart_off_switch_and_message_deletion() {
    let (_temp, _, ai) = fixture();
    let (mail_temp, mail, id) = private_mail(b"Subject: Subject\r\n\r\nBody");
    let another = uuid::Uuid::new_v4().to_string();
    mail.database.with_connection(|db| {
        db.execute("INSERT INTO messages(id,account_id,date) SELECT ?2,account_id,unixepoch() FROM messages WHERE id=?1", params![id, another])?;
        Ok(())
    }).unwrap();
    let mut first =
        privacy::Context::persistent(privacy::Settings::default(), &mail.database).unwrap();
    let title = first.protect("Call +86 138 1234 5678").unwrap();
    digests::save_protected(
        &mail.database,
        &id,
        &no_deadline(title.clone()),
        TargetLanguage::English,
        &first.tokens,
    )
    .unwrap();
    let mut second =
        privacy::Context::persistent(privacy::Settings::default(), &mail.database).unwrap();
    let title2 = second.protect("Call 13812345678").unwrap();
    assert_eq!(title, title2);
    digests::save_protected(
        &mail.database,
        &another,
        &no_deadline(title2),
        TargetLanguage::English,
        &second.tokens,
    )
    .unwrap();
    ai.select_privacy(PrivacySelection {
        privacy_mode: false,
        confirmed: true,
    })
    .unwrap();
    assert_eq!(
        ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
        "Call +86 138 1234 5678"
    );
    assert_eq!(
        ai.get_digest(&mail, &another)
            .unwrap()
            .unwrap()
            .summary
            .title,
        "Call 13812345678"
    );
    let reopened = Database::open(mail_temp.path().join("mail.db")).unwrap();
    assert_eq!(
        digests::get(&reopened, &id).unwrap().unwrap().summary.title,
        "Call +86 138 1234 5678"
    );
    mail.database
        .with_connection(|db| {
            db.execute("DELETE FROM messages WHERE id=?1", [&id])?;
            assert_eq!(
                db.query_row("SELECT count(*) FROM email_ai_privacy_tokens", [], |row| {
                    row.get::<_, u32>(0)
                })?,
                1
            );
            db.execute("DELETE FROM messages WHERE id=?1", [&another])?;
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM email_ai_privacy_token_refs",
                    [],
                    |row| row.get::<_, u32>(0)
                )?,
                0
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM email_ai_privacy_tokens", [], |row| {
                    row.get::<_, u32>(0)
                })?,
                0
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn clearing_and_rollback_restore_remove_all_token_records() {
    for rollback in [false, true] {
        let (_temp, _, ai) = fixture();
        let (_mail_temp, mail, id) = private_mail(b"Subject: Subject\r\n\r\nBody");
        let mut ctx =
            privacy::Context::persistent(privacy::Settings::default(), &mail.database).unwrap();
        let title = ctx.protect("Password: Xk9#mP2q").unwrap();
        digests::save_protected(
            &mail.database,
            &id,
            &no_deadline(title),
            TargetLanguage::English,
            &ctx.tokens,
        )
        .unwrap();
        if rollback {
            assert_eq!(ai.restore_digests(&mail).unwrap(), 1);
            assert_eq!(
                ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
                "Password: Xk9#mP2q"
            );
            assert_eq!(ai.restore_digests(&mail).unwrap(), 0);
        } else {
            assert_eq!(ai.clear_digests(&mail).unwrap(), 1);
            assert!(ai.get_digest(&mail, &id).unwrap().is_none());
        }
        mail.database
            .with_connection(|db| {
                for table in ["email_ai_privacy_tokens", "email_ai_privacy_token_refs"] {
                    assert_eq!(
                        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                            .get::<_, u32>(0))?,
                        0
                    );
                }
                Ok(())
            })
            .unwrap();
    }
}

#[tokio::test]
async fn overview_protects_legacy_plain_titles_and_restores_highlights() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = private_mail(b"Subject: Subject\r\n\r\nBody");
    digests::save(
        &mail.database,
        &id,
        &no_deadline("Call 13812345678".into()),
        TargetLanguage::English,
    )
    .unwrap();
    let (endpoint, captured, server) = reply_service(|request| {
        let input = model_input(request);
        completion(
            &serde_json::json!([{"category":"notification","highlights":[input[0]["title"]]}])
                .to_string(),
        )
    })
    .await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let output = ai
        .generate_summary_overview(
            &mail,
            &today(),
            &uuid::Uuid::new_v4().to_string(),
            &settings.summarization_version,
            || Ok(()),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output[0].highlights, ["Call 13812345678"]);
    let request = captured.await.unwrap();
    assert!(!model_input(&request).to_string().contains("13812345678"));
    assert!(model_input(&request).to_string().contains("PHONE_"));
    server.await.unwrap();
}

#[tokio::test]
async fn unknown_digest_placeholder_keeps_existing_valid_digest_and_errors_are_sanitized() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = private_mail(b"Subject: Verification\r\n\r\nPassword: Xk9#mP2q");
    digests::save(
        &mail.database,
        &id,
        &no_deadline("Existing valid digest".into()),
        TargetLanguage::English,
    )
    .unwrap();
    let (endpoint, captured, server) = mock_service("200 OK", completion(r#"{"category":"notification","title":"⟦PHONE_0123456789⟧","details":null,"deadline_excerpt":null}"#), "", ready(()), true).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let error = ai
        .generate(
            &mail,
            &id,
            EmailAiAction::Summarize,
            &settings.summarization_version,
        )
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("Xk9#mP2q") && !error.to_string().contains("⟦"));
    assert_eq!(
        ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
        "Existing valid digest"
    );
    let request = captured.await.unwrap();
    assert!(!model_input(&request).to_string().contains("Xk9#mP2q"));
    server.await.unwrap();
}

#[tokio::test]
async fn summary_protects_html_nodes_and_excerpts_only_complete_placeholders() {
    let html = concat!(
        "Subject: Call 13812345678\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
        "<table><tr><td>初始密码</td><td>Xk9#mP2q</td></tr></table>",
        "<p>-----BEGIN OPENSSH PRIVATE KEY-----<br>YWJjZGVmZ2hpamts<br>-----END OPENSSH PRIVATE KEY-----</p>",
    ).to_owned();
    let long = format!(
        "Subject: Summary\r\n\r\n{} Call 13812345678 {}",
        "Readable context. ".repeat(6_000),
        "Tail context. ".repeat(6_000)
    );
    for (raw, excerpted) in [(html, false), (long, true)] {
        let (_temp, _, ai) = fixture();
        let (_mail_temp, mail, id) = cached_mail(raw.as_bytes());
        let (endpoint, captured, server) = reply_service(|request| {
            let input = model_input(request);
            completion(&serde_json::json!({"category":"notification","title":input["subject"],"details":null,"deadline_excerpt":null}).to_string())
        }).await;
        ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
            .unwrap();
        let settings = ai.select_features(selection(false, true)).unwrap();
        let result = ai
            .generate(
                &mail,
                &id,
                EmailAiAction::Summarize,
                &settings.summarization_version,
            )
            .await
            .unwrap();
        assert!(
            matches!(result.output, EmailAiOutput::Summary(summary) if summary.source_excerpted == excerpted)
        );
        let request = captured.await.unwrap();
        let input = model_input(&request);
        let subject = input["subject"].as_str().unwrap();
        let body = input["body"].as_str().unwrap();
        assert!(subject.len() + body.len() <= message::MAX_INPUT_BYTES);
        for text in [subject, body] {
            assert!(!text.contains("13812345678"), "PHONE was not protected");
            assert!(!text.contains("Xk9#mP2q"), "PASSWORD was not protected");
            assert!(
                !text.contains("YWJjZGVmZ2hpamts"),
                "PRIVATE_KEY was not protected"
            );
            assert_eq!(text.matches('⟦').count(), privacy::placeholders(text).len());
        }
        if !excerpted {
            assert!(body.contains("PASSWORD_") && body.contains("PRIVATE_KEY_"));
        }
        server.await.unwrap();
    }
}

#[tokio::test]
async fn altered_placeholder_is_displayed_literally_without_guessing() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = private_mail(b"Subject: Call 13812345678\r\n\r\nBody");
    let literal = "⟦PHONE_0123 456789⟧";
    let output = serde_json::json!({"category":"notification","title":literal,"details":null,"deadline_excerpt":null}).to_string();
    let (endpoint, captured, server) =
        mock_service("200 OK", completion(&output), "", ready(()), true).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let result = ai
        .generate(
            &mail,
            &id,
            EmailAiAction::Summarize,
            &settings.summarization_version,
        )
        .await
        .unwrap();
    assert!(matches!(result.output, EmailAiOutput::Summary(summary) if summary.title == literal));
    assert_eq!(
        ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
        literal
    );
    captured.await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn automatic_verification_code_digest_completes_without_pausing() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id) = private_mail("Subject: 482913 是您的验证码\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n您的登录验证码为 482913，5 分钟内有效".as_bytes());
    let (endpoint, captured, server) = reply_service(|request| {
        let input = model_input(request);
        completion(&serde_json::json!({"category":"notification","title":input["subject"],"details":null,"deadline_excerpt":null}).to_string())
    }).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    ai.select_features(selection(false, true)).unwrap();
    ai.attach_auto_digests(&mail);
    let settings = ai
        .select_auto_digest(
            &mail,
            AutoDigestSelection {
                enabled: true,
                scope: AutoDigestScope::NewOnly,
                confirmed: false,
            },
        )
        .unwrap();
    let since = settings.auto_digest_since.unwrap();
    mail.database
        .with_connection(|db| {
            db.execute(
                "UPDATE messages SET ai_arrived_at=?2 WHERE id=?1",
                params![id, since + 1],
            )?;
            automatic::enqueue_auto_arrival(db, &id, since)?;
            Ok(())
        })
        .unwrap();
    let worker = tokio::spawn(ai.clone().run_auto_digests(mail.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        while ai.get_digest(&mail, &id).unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        ai.get_digest(&mail, &id).unwrap().unwrap().summary.title,
        "482913 是您的验证码"
    );
    assert!(ai.settings().unwrap().auto_digest_error.is_none());
    let request = captured.await.unwrap();
    assert!(!model_input(&request).to_string().contains("482913"));
    worker.abort();
    server.await.unwrap();
}

#[tokio::test]
async fn final_payload_guard_protects_credentials_split_between_fields() {
    let (_temp, _, ai) = fixture();
    let (endpoint, captured, server) = reply_service(|_| completion("Connection succeeded")).await;
    let route = ai
        .settings
        .prepare_draft(
            &draft(None, &endpoint, CredentialUpdate::Remove),
            SAMPLE_MODEL,
        )
        .unwrap();
    let mut ctx = privacy::Context::ephemeral(privacy::Settings::default());
    let input = serde_json::json!({"subject":"Initial password", "body":"Xk9#mP2q"});
    ai.client
        .complete(&route, "Return a short reply", &input, &mut ctx)
        .await
        .unwrap();
    let request = captured.await.unwrap();
    assert!(!request.body.to_string().contains("Xk9#mP2q"));
    server.await.unwrap();
}

#[tokio::test]
async fn translator_markup_preserves_tokens_and_keeps_other_markup_as_inert_text() {
    for service in [TranslationService::Azure, TranslationService::DeepL] {
        let (_temp, _, ai) = fixture();
        let (endpoint, captured, server) = reply_service(move |request| {
            let text = if service == TranslationService::Azure {
                &request.body[0]["Text"]
            } else {
                &request.body["text"][0]
            };
            if service == TranslationService::Azure {
                serde_json::json!([{"translations":[{"text":text}]}]).to_string()
            } else {
                serde_json::json!({"translations":[{"text":text}]}).to_string()
            }
        })
        .await;
        let mut route = ai
            .settings
            .prepare_translation_draft(&if service == TranslationService::Azure {
                azure_draft(&endpoint, key("synthetic-key"))
            } else {
                TranslationProviderDraft::DeepL {
                    credential: key("synthetic-key:fx"),
                }
            })
            .unwrap();
        route.endpoint = url::Url::parse(&endpoint).unwrap();
        let mut ctx = privacy::Context::ephemeral(privacy::Settings::default());
        let source = ctx.protect("Call 13812345678 & keep <literal>.").unwrap();
        let output = ai
            .client
            .translate_batch(&route, &[&source], &mut ctx)
            .await
            .unwrap();
        assert_eq!(output, [source]);
        let request = captured.await.unwrap();
        if service == TranslationService::Azure {
            assert!(request.path.contains("textType=html"));
            assert!(request.body[0]["Text"]
                .as_str()
                .unwrap()
                .contains("notranslate"));
        } else {
            assert_eq!(request.body["tag_handling"], "xml");
            assert_eq!(request.body["ignore_tags"], "pipit-privacy");
        }
        server.await.unwrap();
    }
}

#[tokio::test]
#[ignore = "uses the saved chat-model configuration and sends only a synthetic placeholder sample"]
async fn live_privacy_chat_placeholder_spike() {
    let path = PathBuf::from(
        std::env::var("PIPIT_PRIVACY_SPIKE_SETTINGS")
            .expect("set PIPIT_PRIVACY_SPIKE_SETTINGS to a saved test configuration"),
    );
    let ai = EmailAi::open(
        path,
        Arc::new(crate::secrets::OsSecretStore::new_model("io.pipit.mail")),
    )
    .unwrap();
    let settings = ai.settings().unwrap();
    let provider = settings
        .providers
        .iter()
        .find(|provider| provider.models.iter().any(|model| model.enabled))
        .expect("selected model required");
    let model = provider
        .models
        .iter()
        .find(|model| model.enabled)
        .unwrap()
        .model
        .clone();
    let draft = ProviderDraft {
        id: Some(provider.id.clone()),
        name: provider.name.clone(),
        endpoint: provider.endpoint.clone(),
        models: provider.models.clone(),
        credential: CredentialUpdate::Keep,
    };
    let route = ai.settings.prepare_draft(&draft, &model).unwrap();
    let mut ctx = privacy::Context::ephemeral(privacy::Settings::default());
    let sample = ["Please call ⟦PHONE_0123456789⟧ tomorrow."];
    let result = ai.client.complete(&route, "Translate the JSON string array into Chinese. Return only a JSON string array with the same length. Preserve each ⟦CATEGORY_ID⟧ placeholder exactly.", &sample, &mut ctx).await.unwrap();
    let result: Vec<String> = serde_json::from_str(summary::model_json(&result)).unwrap();
    let kept = result.len() == 1 && privacy::validate_translation(sample[0], &result[0]);
    println!("chat_model_placeholder_unchanged={kept}");
    assert!(kept);
}
