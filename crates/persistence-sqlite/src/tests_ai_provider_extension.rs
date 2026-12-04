//! Issue #1637: migration 0031 rebuilds `ai_provider_configs` for the
//! `extension` provider type without touching existing rows or the chat
//! sessions that reference a provider.

use sqlx::migrate::Migrator;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions as _, Row, SqliteConnection};

async fn insert_provider(
    conn: &mut SqliteConnection,
    id: &str,
    ty: &str,
    cred: Option<&str>,
    active: bool,
    ext: Option<(&str, &str)>,
) -> Result<(), sqlx::Error> {
    let base = "INSERT INTO ai_provider_configs (id, provider_type, display_name, base_url, \
                model, supports_native_tool_calling, credential_ref, is_active, created_at, \
                updated_at";
    let q = if ext.is_some() {
        format!("{base}, extension_kind, extension_settings) VALUES (?, ?, 'n', NULL, 'm', 1, ?, ?, 't', 't', ?, ?)")
    } else {
        format!("{base}) VALUES (?, ?, 'n', 'https://x', 'm', 1, ?, ?, 't', 't')")
    };
    let mut query = sqlx::query(sqlx::AssertSqlSafe(q))
        .bind(id)
        .bind(ty)
        .bind(cred)
        .bind(active);
    if let Some((k, s)) = ext {
        query = query.bind(k).bind(s);
    }
    query.execute(conn).await.map(|_| ())
}

#[tokio::test]
async fn migration_0031_keeps_rows_and_chat_references() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let mut conn = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true)
        .connect()
        .await
        .unwrap();
    let old = Migrator {
        migrations: std::borrow::Cow::Owned(
            sqlx::migrate!()
                .iter()
                .filter(|m| m.version <= 30)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    old.run(&mut conn).await.unwrap();
    for (i, ty) in ["openai", "anthropic", "generic_openai_compatible", "ollama"]
        .iter()
        .enumerate()
    {
        // Every column gets a distinct, non-default value.
        sqlx::query(
            "INSERT INTO ai_provider_configs (id, provider_type, display_name, base_url, \
             model, supports_native_tool_calling, credential_ref, is_active, created_at, \
             updated_at, extra_headers, attestation_url, max_tokens_override, \
             web_research_enabled) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(format!("p{i}"))
        .bind(*ty)
        .bind(format!("name-{i}"))
        .bind(format!("https://base-{i}.example"))
        .bind(format!("model-{i}"))
        .bind(i % 2 == 1)
        .bind(format!("cred-{i}"))
        .bind(i == 1)
        .bind(format!("created-{i}"))
        .bind(format!("updated-{i}"))
        .bind(format!("[[\"X-H{i}\",\"v{i}\"]]"))
        .bind(format!("https://att-{i}.example"))
        .bind(1000 + i as i64)
        .bind(i % 2 == 0)
        .execute(&mut conn)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO servers (id, name, host, port, username, auth_method, notes, \
         post_ingest_policy, ai_injection_check_enabled, created_at, updated_at) \
         VALUES ('s', 'n', 'h', 22, 'u', '\"Agent\"', '', 'Strict', 1, 't', 't')",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (id, server_id, started_at, ai_provider_id) \
         VALUES ('c', 's', 't', 'p2')",
    )
    .execute(&mut conn)
    .await
    .unwrap();

    sqlx::migrate!().run(&mut conn).await.unwrap();

    let rows = sqlx::query("SELECT * FROM ai_provider_configs ORDER BY id")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(rows.len(), 4);
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r.get::<String, _>("id"), format!("p{i}"));
        assert_eq!(
            r.get::<String, _>("provider_type"),
            ["openai", "anthropic", "generic_openai_compatible", "ollama"][i]
        );
        assert_eq!(r.get::<String, _>("display_name"), format!("name-{i}"));
        assert_eq!(
            r.get::<String, _>("base_url"),
            format!("https://base-{i}.example")
        );
        assert_eq!(r.get::<String, _>("model"), format!("model-{i}"));
        assert_eq!(r.get::<bool, _>("supports_native_tool_calling"), i % 2 == 1);
        assert_eq!(r.get::<String, _>("credential_ref"), format!("cred-{i}"));
        assert_eq!(r.get::<bool, _>("is_active"), i == 1);
        assert_eq!(r.get::<String, _>("created_at"), format!("created-{i}"));
        assert_eq!(r.get::<String, _>("updated_at"), format!("updated-{i}"));
        assert_eq!(
            r.get::<String, _>("extra_headers"),
            format!("[[\"X-H{i}\",\"v{i}\"]]")
        );
        assert_eq!(
            r.get::<String, _>("attestation_url"),
            format!("https://att-{i}.example")
        );
        assert_eq!(r.get::<i64, _>("max_tokens_override"), 1000 + i as i64);
        assert_eq!(r.get::<bool, _>("web_research_enabled"), i % 2 == 0);
        assert!(r.get::<Option<String>, _>("extension_kind").is_none());
        assert!(r.get::<Option<String>, _>("extension_settings").is_none());
    }
    let chat: Option<String> =
        sqlx::query_scalar("SELECT ai_provider_id FROM chat_sessions WHERE id = 'c'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(chat.as_deref(), Some("p2"), "chat reference survives");

    // An extension row without credential is accepted.
    insert_provider(
        &mut conn,
        "e",
        "extension",
        None,
        false,
        Some(("acme", "{}")),
    )
    .await
    .unwrap();
    // Unknown provider type, extension without kind fields, built-in without
    // credential, built-in with extension fields: all rejected.
    assert!(
        insert_provider(&mut conn, "x1", "bogus", Some("c"), false, None)
            .await
            .is_err()
    );
    assert!(
        insert_provider(&mut conn, "x2", "extension", None, false, None)
            .await
            .is_err()
    );
    assert!(
        insert_provider(&mut conn, "x3", "openai", None, false, None)
            .await
            .is_err()
    );
    assert!(insert_provider(
        &mut conn,
        "x4",
        "openai",
        Some("c"),
        false,
        Some(("a", "{}"))
    )
    .await
    .is_err());
    // Single-active index kept.
    assert!(
        insert_provider(&mut conn, "x5", "ollama", Some("c"), true, None)
            .await
            .is_err()
    );
}
