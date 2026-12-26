use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn temporary(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mail-audit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}
fn raw_attachment(body: &str) -> Vec<u8> {
    format!("From: sender@example.invalid\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nbody\r\n--x\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=report.txt\r\n\r\n{body}\r\n--x--\r\n").into_bytes()
}
#[test]
fn save_all_keeps_existing_and_duplicate_names() {
    let dir = temporary("save-all");
    fs::write(dir.join("report.txt"), b"existing").unwrap();
    let raw = raw_attachment("first");
    assert_eq!(save_all_raw(&raw, &dir).unwrap(), 1);
    assert_eq!(save_all_raw(&raw_attachment("second"), &dir).unwrap(), 1);
    assert_eq!(fs::read(dir.join("report.txt")).unwrap(), b"existing");
    let mut contents = fs::read_dir(&dir)
        .unwrap()
        .map(|p| fs::read(p.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    contents.sort();
    assert_eq!(
        contents,
        vec![b"existing".to_vec(), b"first".to_vec(), b"second".to_vec()]
    );
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn separate_forwards_with_same_uid_keep_original_bytes() {
    let dir = temporary("forward");
    let first = forward_raw(&raw_attachment("first"), &dir, 7).unwrap();
    let second = forward_raw(&raw_attachment("second"), &dir, 7).unwrap();
    assert_ne!(first[0].path, second[0].path);
    assert_eq!(fs::read(&first[0].path).unwrap(), b"first");
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn rejected_tagged_store_is_an_error() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for response in ["NO permission denied", "BAD invalid flag"] {
            let (client, server) = tokio::io::duplex(4096);
            let server = tokio::spawn(async move {
                let mut server = BufReader::new(server);
                for answer in ["OK login", response] {
                    let mut line = String::new();
                    server.read_line(&mut line).await.unwrap();
                    let tag = line.split_whitespace().next().unwrap();
                    server
                        .get_mut()
                        .write_all(format!("{tag} {answer}\r\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
            let mut session = Client::new(client).login("fake", "fake").await.unwrap();
            assert!(store_flags(&mut session, "7", "+FLAGS.SILENT (test)")
                .await
                .is_err());
            server.await.unwrap();
        }
    });
}

#[test]
fn failed_credentials_restore_both_independent_previous_values() {
    for fail_persist in [false, true] {
        let previous = vec![Some("old app".to_string()), Some("old cli".to_string())];
        let mut values = previous.clone();
        let mut failed = false;
        let result = replace_credentials(
            &previous,
            "new",
            |index, value| {
                if index == 1 && !failed && !fail_persist {
                    failed = true;
                    return Err("write failure".into());
                }
                values[index] = value.map(str::to_string);
                Ok(())
            },
            || {
                if fail_persist {
                    Err("file failure".into())
                } else {
                    Ok(())
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(values, previous);
    }
}

#[test]
fn confirmed_work_is_not_held_by_a_silent_logout() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, server) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let mut line = String::new();
            server.read_line(&mut line).await.unwrap();
            server
                .get_mut()
                .write_all(
                    format!("{} OK login\r\n", line.split_whitespace().next().unwrap()).as_bytes(),
                )
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let mut session = Client::new(client).login("fake", "fake").await.unwrap();
        let result = tokio::time::timeout(
            Duration::from_millis(200),
            finish_session(&mut session, Duration::from_millis(10)),
        )
        .await;
        server.abort();
        assert!(result.is_ok());
    });
}
#[test]
fn failed_rollback_is_reported() {
    let result = replace_credentials(
        &[Some("app".into()), None],
        "new",
        |index, value| {
            if index == 1 || value == Some("app") {
                Err("denied".into())
            } else {
                Ok(())
            }
        },
        || Ok(()),
    );
    assert!(result.unwrap_err().contains("не удалось восстановить"));
}
#[test]
fn outgoing_draft_cannot_switch_sender() {
    let outgoing = OutgoingMessage {
        account_email: "first@example.invalid".into(),
        to: "to@example.invalid".into(),
        subject: "draft".into(),
        text: "text".into(),
        html: None,
        attachments: vec![],
    };
    assert!(build_outgoing("second@example.invalid", outgoing)
        .unwrap_err()
        .contains("Аккаунт изменился"));
}

#[test]
fn watcher_recovers_from_capability_select_idle_failures_and_polls() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let notifications = std::sync::atomic::AtomicUsize::new(0);
        let connect = || {
            let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async move {
                let (client, server) = tokio::io::duplex(4096);
                tokio::spawn(async move {
                    let mut server = BufReader::new(server);
                    loop {
                        let mut line = String::new();
                        if server.read_line(&mut line).await.unwrap_or(0) == 0 {
                            break;
                        }
                        let tag = line.split_whitespace().next().unwrap();
                        let response = if line.contains("CAPABILITY") {
                            if attempt == 0 {
                                format!("{tag} NO temporary\r\n")
                            } else {
                                format!(
                                    "* CAPABILITY IMAP4rev1 {}\r\n{tag} OK caps\r\n",
                                    if attempt == 2 { "IDLE" } else { "" }
                                )
                            }
                        } else if line.contains("SELECT") {
                            if attempt == 1 {
                                format!("{tag} NO temporary\r\n")
                            } else {
                                format!("* 0 EXISTS\r\n{tag} OK select\r\n")
                            }
                        } else if line.contains("IDLE") {
                            format!("{tag} BAD temporary\r\n")
                        } else if line.contains("LOGOUT") {
                            format!("* BYE logout\r\n{tag} OK done\r\n")
                        } else {
                            format!("{tag} OK done\r\n")
                        };
                        if server
                            .get_mut()
                            .write_all(response.as_bytes())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                Client::new(client)
                    .login("fake", "fake")
                    .await
                    .map_err(|(e, _)| e.to_string())
            }
        };
        let _ = tokio::time::timeout(
            Duration::from_millis(150),
            watch_loop(
                connect,
                "INBOX",
                || {
                    notifications.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                },
                Duration::from_millis(1),
                Duration::from_millis(5),
            ),
        )
        .await;
        assert!(
            attempts.load(std::sync::atomic::Ordering::Relaxed) >= 5,
            "attempts={}, notifications={}",
            attempts.load(std::sync::atomic::Ordering::Relaxed),
            notifications.load(std::sync::atomic::Ordering::Relaxed)
        );
        assert!(notifications.load(std::sync::atomic::Ordering::Relaxed) >= 3);
    });
}

#[test]
fn label_removal_visits_every_selectable_folder_and_rejects_partial_failure() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for reject_second in [false, true] {
            let (client, server) = tokio::io::duplex(4096);
            let server = tokio::spawn(async move {
                let mut server = BufReader::new(server); let mut selected = String::new(); let mut changed = Vec::new();
                loop {
                    let mut line = String::new(); if server.read_line(&mut line).await.unwrap_or(0) == 0 { break; }
                    let tag = line.split_whitespace().next().unwrap();
                    let response = if line.contains(" LIST ") { format!("* LIST () \"/\" \"INBOX\"\r\n* LIST () \"/\" \"Archive\"\r\n* LIST (\\Noselect) \"/\" \"Parent\"\r\n{tag} OK list\r\n") }
                    else if line.contains(" SELECT ") { selected = if line.contains("Archive") { "Archive" } else { "INBOX" }.into(); format!("* 1 EXISTS\r\n{tag} OK select\r\n") }
                    else if line.contains("UID SEARCH") { format!("* SEARCH 7\r\n{tag} OK search\r\n") }
                    else if line.contains("UID STORE") { changed.push(selected.clone()); format!("{tag} {}\r\n", if reject_second && selected == "Archive" { "NO rejected" } else { "OK changed" }) }
                    else { format!("{tag} OK login\r\n") };
                    if server.get_mut().write_all(response.as_bytes()).await.is_err() { break; }
                }
                changed
            });
            let mut session = Client::new(client).login("fake", "fake").await.unwrap();
            let result = change_label_mailboxes(&mut session, "emailcli-test", None).await;
            drop(session);
            assert_eq!(result.is_err(), reject_second);
            assert_eq!(server.await.unwrap(), ["INBOX", "Archive"]);
        }
    });
}
#[test]
fn generation_mismatch_rejects_uid_and_account_reuse() {
    let context = MessageContext {
        account_email: "a@example.invalid".into(),
        uid_validity: 1,
    };
    assert!(context.check("a@example.invalid", Some(1)).is_ok());
    assert!(context.check("a@example.invalid", Some(2)).is_err());
    assert!(context.check("a@example.invalid", None).is_err());
    assert!(context.check("b@example.invalid", Some(1)).is_err());
}

#[test]
fn filtered_select_invalidates_old_uid_generation_before_opening_body() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let email = format!("mail-generation-{}@example.invalid", std::process::id());
        cache::purge(&email);
        let summary = MessageSummary {
            uid: 7,
            subject: "old".into(),
            from_name: "".into(),
            from_address: "".into(),
            date: 0,
            seen: false,
            flagged: false,
            labels: vec![],
            size: 1,
            has_attachments: false,
        };
        cache::write_page(
            &email,
            "INBOX",
            &CachedPage {
                version: cache::CACHE_VERSION,
                uid_validity: Some(1),
                uid_next: Some(8),
                page: MessagePage {
                    uid_validity: Some(1),
                    items: vec![summary.clone()],
                    total: 1,
                    unseen: 1,
                },
            },
        )
        .unwrap();
        cache::write_detail(
            &email,
            "INBOX",
            Some(1),
            &MessageDetail {
                summary,
                to: "".into(),
                body_text: Some("old body".into()),
                body_html: None,
                attachments: vec![],
            },
        )
        .unwrap();
        let (client, server) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            for answer in ["", "* 1 EXISTS\r\n* OK [UIDVALIDITY 2] current\r\n"] {
                let mut line = String::new();
                server.read_line(&mut line).await.unwrap();
                server
                    .get_mut()
                    .write_all(
                        format!(
                            "{answer}{} OK done\r\n",
                            line.split_whitespace().next().unwrap()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        });
        let mut session = Client::new(client).login("fake", "fake").await.unwrap();
        assert!(cache::read_detail(&email, "INBOX", 7).is_some());
        select_mailbox(&mut session, &email, "INBOX", None)
            .await
            .unwrap();
        assert!(cache::read_detail(&email, "INBOX", 7).is_none());
        assert!(cache::read_page(&email, "INBOX").is_none());
        server.await.unwrap();
        cache::purge(&email);
    });
}
