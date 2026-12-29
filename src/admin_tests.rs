use super::*;
use axum::body::to_bytes;
use tower::ServiceExt;
use webauthn_authenticator_rs::{WebauthnAuthenticator, softpasskey::SoftPasskey};

pub(super) fn fixture() -> (tempfile::TempDir, Shared) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("content");
    fs::create_dir_all(root.join("media/uploads")).unwrap();
    let site = serde_json::json!({"schema_version":1,"title":"Test archive","base_url":"https://www.example.com","timezone":"America/Sao_Paulo","page_size":10,"categories":[{"id":"3","name":"Artigos","slug":"artigos","parent":"0"}],"authors":[{"id":"1","name":"Autor","slug":"autor"}],"navigation":[],"redirects":{},"expected_missing":[],"observed_paths":[],"banner":null});
    write_json(&root.join("site.json"), &site).unwrap();
    let metadata = serde_json::json!({"schema_version":1,"id":"wp-1","wordpress_id":"1","kind":"post","status":"published","title":"Original","published_at":"2026-10-16T15:00:00-03:00","modified_at":"2026-10-16T15:00:00-03:00","original_published_local":"2026-10-16 15:00:00","original_published_gmt":"2026-10-16 18:00:00","permalink":"/artigos/original/","categories":["artigos"],"tags":[],"author":"1","featured_image":null,"featured_image_alt":null,"featured_image_caption":null,"legacy_urls":[],"listings":[]});
    write_json(&root.join("articles/wp-1/metadata.json"), &metadata).unwrap();
    fs::write(root.join("articles/wp-1/body.html"), "<p>Original body</p>").unwrap();
    let state = temp.path().join("state");
    let db = database(&state).unwrap();
    for (key, value) in [
        ("user_id", Uuid::new_v4().to_string()),
        ("origin", "http://localhost:8781".into()),
        ("rp_id", "localhost".into()),
        ("recovery_hash", digest("offline-test-secret")),
    ] {
        db.execute("INSERT INTO settings VALUES(?1,?2)", params![key, value])
            .unwrap();
    }
    db.execute(
        "INSERT INTO bootstrap VALUES(1,?1,?2)",
        params![digest(&"a".repeat(64)), now() + 600],
    )
    .unwrap();
    drop(db);
    let app = make_app(
        root,
        &state,
        "http://localhost:8781".into(),
        "localhost".into(),
    )
    .unwrap();
    (temp, app)
}
async fn call(
    app: &Shared,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    csrf: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, HeaderMap, serde_json::Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost:8781")
        .header("origin", "http://localhost:8781")
        .header("content-type", "application/json");
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    if let Some(csrf) = csrf {
        request = request.header("x-csrf-token", csrf);
    }
    let response = router(app.clone())
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 20 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or_default(),
    )
}
fn session_cookie(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all("set-cookie")
        .iter()
        .find_map(|h| {
            let h = h.to_str().unwrap();
            h.starts_with(&format!("{name}="))
                .then(|| h.split(';').next().unwrap().to_owned())
        })
        .unwrap()
}
fn authenticated(app: &Shared) -> (String, String) {
    let (headers, csrf) = app.establish().unwrap();
    (session_cookie(&headers, SESSION_COOKIE), csrf)
}

#[tokio::test]
async fn library_upload_order_is_persistent_precedes_pagination_and_ignores_caption_edits() {
    let (temp, app) = fixture();
    let root = temp.path().join("content");
    for i in 0..50 {
        fs::write(root.join(format!("media/uploads/a-old-{i}.png")), b"image").unwrap();
    }
    for name in ["zzz-first.png", "yyy-second.png"] {
        fs::write(root.join("media/uploads").join(name), b"image").unwrap();
        library::uploaded(&root, &format!("/uploads/{name}"), name).unwrap();
    }
    let (cookie, csrf) = authenticated(&app);
    let (_, _, first) = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(first["total"], 52);
    assert_eq!(first["images"].as_array().unwrap().len(), 48);
    assert_eq!(first["images"][0]["path"], "/uploads/yyy-second.png");
    assert_eq!(first["images"][1]["path"], "/uploads/zzz-first.png");
    let timestamp = first["images"][1]["uploaded_at"].clone();
    let edit = serde_json::json!({"path":"/uploads/zzz-first.png","revision":first["revision"],"alt":"Description","caption":"Saved caption","deleted":false});
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            Some(&csrf),
            edit
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, _, second) = call(
        &app,
        "GET",
        "/api/library?offset=48",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(second["images"].as_array().unwrap().len(), 4);
    assert!(
        second["images"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| !i["path"].as_str().unwrap().contains("first")
                && !i["path"].as_str().unwrap().contains("second"))
    );
    drop(app);
    let app = make_app(
        root.clone(),
        &temp.path().join("state"),
        "http://localhost:8781".into(),
        "localhost".into(),
    )
    .unwrap();
    let (_, _, reopened) = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(reopened["images"][0]["path"], "/uploads/yyy-second.png");
    assert_eq!(reopened["images"][1]["uploaded_at"], timestamp);
    library::uploaded(&root, "/uploads/zzz-first.png", "zzz-first.png").unwrap();
    let (_, _, uploaded_again) = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(uploaded_again["total"], 52);
    assert_eq!(
        uploaded_again["images"][0]["path"],
        "/uploads/zzz-first.png"
    );
    assert_eq!(uploaded_again["images"][0]["caption"], "Saved caption");
}

#[tokio::test]
async fn empty_trash_requires_confirmation_rejects_races_and_survives_restart() {
    let (temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (_, _, original) = call(
        &app,
        "GET",
        "/api/articles/wp-1",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let (_, _, trashed) = call(
        &app,
        "POST",
        "/api/articles/wp-1/trash",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"revision":original["revision"],"trashed":true}),
    )
    .await;
    let (_, _, summary) = call(
        &app,
        "GET",
        "/api/trash",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(summary["items"].as_array().unwrap().len(), 1);
    let mut payload =
        serde_json::json!({"revision":summary["revision"],"confirmation":"ESVAZIAR LIXEIRA"});
    assert_eq!(
        call(&app, "POST", "/api/trash", None, None, payload.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/trash",
            Some(&cookie),
            None,
            payload.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    payload["confirmation"] = serde_json::json!("yes");
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/trash",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    payload["confirmation"] = serde_json::json!("ESVAZIAR LIXEIRA");
    let (_, _, restored) = call(
        &app,
        "POST",
        "/api/articles/wp-1/trash",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"revision":trashed["revision"],"trashed":false}),
    )
    .await;
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/trash",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/articles/wp-1/trash",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"revision":restored["revision"],"trashed":true})
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, _, summary) = call(
        &app,
        "GET",
        "/api/trash",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    payload["revision"] = summary["revision"].clone();
    // Another active draft must not be removed.
    let (_, _, survivor) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    fs::write(
        temp.path().join("content/media/uploads/shared.png"),
        b"image",
    )
    .unwrap();
    let (status, _, result) = call(
        &app,
        "POST",
        "/api/trash",
        Some(&cookie),
        Some(&csrf),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["deleted"], 1);
    assert_eq!(result["cleanup_pending"], 0);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/articles/wp-1",
            Some(&cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert!(!temp.path().join("content/editorial/wp-1").exists());
    assert!(temp.path().join("content/articles/wp-1/body.html").exists());
    assert!(
        temp.path()
            .join("content/media/uploads/shared.png")
            .exists()
    );
    let reopened = Store::open(temp.path().join("content")).unwrap();
    assert!(!reopened.entries.contains_key("wp-1"));
    assert!(
        reopened
            .entries
            .contains_key(survivor["metadata"]["id"].as_str().unwrap())
    );
}

#[tokio::test]
async fn image_library_is_private_versioned_and_preserves_existing_urls() {
    let (temp, app) = fixture();
    let image = "/uploads/library.png";
    fs::write(
        temp.path().join("content/media/uploads/library.png"),
        b"existing-passive-image",
    )
    .unwrap();
    let (cookie, csrf) = authenticated(&app);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/library",
            None,
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, _, catalog) = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(catalog["total"], 1);
    let update = serde_json::json!({"path":image,"revision":catalog["revision"],"alt":"Descrição <segura>","caption":"Legenda & poesia","deleted":false});
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            None,
            update.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            Some(&csrf),
            update.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            Some(&csrf),
            update
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, _, catalog) = call(
        &app,
        "GET",
        "/api/library?q=descricao",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(catalog["images"][0]["alt"], "Descrição <segura>");
    let mut update = serde_json::json!({"path":image,"revision":catalog["revision"],"alt":"Descrição <segura>","caption":"Legenda & poesia","deleted":true});
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            Some(&csrf),
            update.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, _, active) = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(active["total"], 0);
    let (_, _, removed) = call(
        &app,
        "GET",
        "/api/library?deleted=true",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(removed["total"], 1);
    assert_eq!(
        fs::read(temp.path().join("content/media/uploads/library.png")).unwrap(),
        b"existing-passive-image"
    );
    update["revision"] = removed["revision"].clone();
    update["deleted"] = serde_json::json!(false);
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/library",
            Some(&cookie),
            Some(&csrf),
            update
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(Store::open(temp.path().join("content")).is_ok());
    fs::write(
        temp.path().join("content/media/uploads/ação #1?.png"),
        b"passive-image",
    )
    .unwrap();
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/media/uploads/a%C3%A7%C3%A3o%20%231%3F.png",
            Some(&cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn production_identity_and_duplicate_featured_preview() {
    let (temp, mut app) = fixture();
    let mutable = Arc::get_mut(&mut app).unwrap();
    mutable.environment = "production".into();
    mutable.environment_label = "Produção".into();
    mutable.store.lock().unwrap().site.title = "Outra publicação".into();
    let (_, _, status) = call(
        &app,
        "GET",
        "/api/status",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status["staging"], false);
    assert_eq!(status["environment"], "production");
    assert_eq!(status["site_title"], "Outra publicação");
    let (cookie, csrf) = authenticated(&app);
    let (_, _, session) = call(
        &app,
        "GET",
        "/api/session",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(session["environment_label"], "Produção");
    fs::write(
        temp.path().join("content/media/uploads/one.png"),
        b"passive-image",
    )
    .unwrap();
    let payload = serde_json::json!({"title":"One image","html":"<figure><img src='/uploads/one.png' alt='Body description'><figcaption>Body caption</figcaption></figure>","featured_image":"/uploads/one.png","featured_image_alt":"Old description","featured_image_caption":"Old caption"});
    let (status, _, preview) = call(
        &app,
        "POST",
        "/api/preview",
        Some(&cookie),
        Some(&csrf),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let html = preview["html"].as_str().unwrap();
    assert_eq!(html.matches("<img ").count(), 1);
    assert!(html.contains("Body caption"));
}

#[tokio::test]
async fn rejects_unauthenticated_access_csrf_and_foreign_origins() {
    let (_temp, app) = fixture();
    for path in [
        "/api/articles",
        "/api/articles/wp-1",
        "/api/deployments",
        "/api/analytics",
        "/api/credentials",
        "/api/media/uploads/x.png",
    ] {
        assert_eq!(
            call(&app, "GET", path, None, None, serde_json::json!({}))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
    for (path, body) in [
        (
            "/api/publish/wp-1",
            serde_json::json!({"revision":"test","expected_active":"baseline"}),
        ),
        (
            "/api/rollback",
            serde_json::json!({"release":"baseline","expected_active":"new"}),
        ),
    ] {
        assert_eq!(
            call(&app, "POST", path, None, None, body.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        let (cookie, _) = authenticated(&app);
        assert_eq!(
            call(&app, "POST", path, Some(&cookie), None, body).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let (cookie, csrf) = authenticated(&app);
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/articles",
            Some(&cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let request = Request::builder()
        .method("POST")
        .uri("/api/articles")
        .header("host", "localhost:8781")
        .header("origin", "https://evil.example")
        .header("cookie", &cookie)
        .header("x-csrf-token", &csrf)
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        router(app.clone()).oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let request = Request::builder()
        .uri("/api/status")
        .header("host", "evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        router(app.clone()).oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let (_, _, one) = call(
        &app,
        "GET",
        "/api/session",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let (_, _, two) = call(
        &app,
        "GET",
        "/api/session",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(one["csrf"], two["csrf"]);
    assert_eq!(one["csrf"], csrf);
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/logout",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/articles",
            Some(&cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn draft_edits_are_durable_conflict_checked_and_never_change_published_input() {
    let (temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (_, _, original) = call(
        &app,
        "GET",
        "/api/articles/wp-1",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let mut payload = serde_json::json!({"revision":original["revision"],"title":"Revised draft","html":"<p style='text-align:center'>Verse<br>Line</p><script>evil()</script>","permalink":"/artigos/original/","categories":["artigos"],"featured_image":null,"featured_image_alt":"","featured_image_caption":"","published_local":"2026-10-16T15:00:00"});
    let (status, _, saved) = call(
        &app,
        "PUT",
        "/api/articles/wp-1",
        Some(&cookie),
        Some(&csrf),
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["metadata"]["status"], "draft");
    assert!(!saved["html"].as_str().unwrap().contains("<script"));
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/articles/wp-1",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    payload["revision"] = saved["revision"].clone();
    payload["permalink"] = "/changed/".into();
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/articles/wp-1",
            Some(&cookie),
            Some(&csrf),
            payload
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let entries = load_entries(&temp.path().join("content")).unwrap();
    assert_eq!(entries[0].metadata.title, "Original");
    assert_eq!(entries[0].body, "<p>Original body</p>");
    let restored = Store::open(temp.path().join("content")).unwrap();
    assert_eq!(restored.entries["wp-1"].metadata.title, "Revised draft");
    assert_eq!(restored.entries["wp-1"].publication_status, "published");
    let (status, _, new) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(new["metadata"]["wordpress_id"], "");
    assert_eq!(load_entries(&temp.path().join("content")).unwrap().len(), 1);
}

async fn send_file(
    app: &Shared,
    cookie: &str,
    csrf: &str,
    bytes: &[u8],
) -> (StatusCode, serde_json::Value) {
    let mut body=b"--testboundary\r\nContent-Disposition: form-data; name=\"image\"; filename=\"untrusted.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n".to_vec();
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--testboundary--\r\n");
    let request = Request::builder()
        .method("POST")
        .uri("/api/uploads")
        .header("host", "localhost:8781")
        .header("origin", "http://localhost:8781")
        .header("cookie", cookie)
        .header("x-csrf-token", csrf)
        .header("content-type", "multipart/form-data; boundary=testboundary")
        .body(Body::from(body))
        .unwrap();
    let response = router(app.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1000000).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn image_uploads_are_decoded_and_preview_capabilities_expire_on_logout() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    assert_eq!(
        send_file(&app, &cookie, &csrf, b"<svg onload='evil()'></svg>")
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let mut image = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let (status, result) = send_file(&app, &cookie, &csrf, &image.into_inner()).await;
    assert_eq!(status, StatusCode::OK);
    let path = result["path"].as_str().unwrap();
    assert!(path.ends_with(".png"));
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("/api/media{path}"),
            None,
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let payload = serde_json::json!({"title":"Preview","html":format!("<p>Text</p><img src='{path}' onerror='evil()'><script>evil()</script>"),"featured_image":null,"featured_image_alt":"","featured_image_caption":""});
    let (status, _, preview) = call(
        &app,
        "POST",
        "/api/preview",
        Some(&cookie),
        Some(&csrf),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let markup = preview["html"].as_str().unwrap();
    assert!(!markup.contains("<script"));
    assert!(!markup.contains("onerror"));
    let image_url = regex::Regex::new(r#"src="http://localhost:8781([^"]+)""#)
        .unwrap()
        .captures(markup)
        .unwrap()[1]
        .to_owned();
    assert_eq!(
        call(&app, "GET", &image_url, None, None, serde_json::json!({}))
            .await
            .0,
        StatusCode::OK
    );
    call(
        &app,
        "POST",
        "/api/logout",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(
        call(&app, "GET", &image_url, None, None, serde_json::json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn webauthn_registration_login_and_replay_protection_use_real_signature_verification() {
    let (_temp, app) = fixture();
    let origin = url::Url::parse("http://localhost:8781").unwrap();
    // Test-only software authenticator and ephemeral database. Never installed as a staging credential.
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let (status, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/register/start",
        None,
        None,
        serde_json::json!({"bootstrap":"a".repeat(64)}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    let options: CreationChallengeResponse =
        serde_json::from_value(flow["options"].clone()).unwrap();
    let credential = authenticator
        .do_registration(origin.clone(), options)
        .unwrap();
    let payload = serde_json::json!({"id":flow["id"],"credential":credential,"name":"Ephemeral test authenticator"});
    let (status, session_headers, _) = call(
        &app,
        "POST",
        "/api/auth/register/finish",
        Some(&cookie),
        None,
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(session_headers.get_all("set-cookie").iter().any(|h| {
        h.to_str()
            .unwrap()
            .contains("HttpOnly; Secure; SameSite=Strict")
    }));
    assert_eq!(count_credentials(&app.db.lock().unwrap()).unwrap(), 1);
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/register/finish",
            Some(&cookie),
            None,
            payload
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/login/start",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    let credential = authenticator
        .do_authentication(
            origin,
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    let payload = serde_json::json!({"id":flow["id"],"credential":credential});
    let (status, headers, _) = call(
        &app,
        "POST",
        "/api/auth/login/finish",
        Some(&cookie),
        None,
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let authenticated = session_cookie(&headers, SESSION_COOKIE);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/articles",
            Some(&authenticated),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/login/finish",
            Some(&cookie),
            None,
            payload
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn webauthn_rejects_mismatched_origin_and_expired_bootstrap() {
    let (_temp, app) = fixture();
    let mut authenticator = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let (_, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/register/start",
        None,
        None,
        serde_json::json!({"bootstrap":"a".repeat(64)}),
    )
    .await;
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    let credential = authenticator
        .do_registration(
            url::Url::parse("http://localhost:8782").unwrap(),
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    let result = call(
        &app,
        "POST",
        "/api/auth/register/finish",
        Some(&cookie),
        None,
        serde_json::json!({"id":flow["id"],"credential":credential,"name":"Rejected"}),
    )
    .await;
    assert_eq!(result.0, StatusCode::BAD_REQUEST);
    assert_eq!(count_credentials(&app.db.lock().unwrap()).unwrap(), 0);
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE bootstrap SET expires_at=0", [])
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/register/start",
            None,
            None,
            serde_json::json!({"bootstrap":"a".repeat(64)})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[ignore = "requires root; disposable recovery fixture only"]
async fn offline_recovery_revokes_old_access_and_enrolls_replacement() {
    assert_eq!(unsafe { libc::geteuid() }, 0);
    let (temp, app) = fixture();
    let origin = url::Url::parse("http://localhost:8781").unwrap();
    let mut old_key = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let (_, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/register/start",
        None,
        None,
        serde_json::json!({"bootstrap":"a".repeat(64)}),
    )
    .await;
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    let credential = old_key
        .do_registration(
            origin.clone(),
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    let (status, headers, _) = call(
        &app,
        "POST",
        "/api/auth/register/finish",
        Some(&cookie),
        None,
        serde_json::json!({"id":flow["id"],"credential":credential,"name":"Disposable old key"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let old_session = session_cookie(&headers, SESSION_COOKIE);
    let (_, headers, pending) = call(
        &app,
        "POST",
        "/api/auth/login/start",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    let old_flow_cookie = session_cookie(&headers, FLOW_COOKIE);
    let old_assertion = old_key
        .do_authentication(
            origin.clone(),
            serde_json::from_value(pending["options"].clone()).unwrap(),
        )
        .unwrap();

    let secret = temp.path().join("offline-secret");
    fs::write(&secret, "offline-test-secret").unwrap();
    let state = temp.path().join("state");
    let outputs = temp.path().join("rotated-secrets");
    recover(&state, &secret, &outputs).unwrap();
    drop(app); // Recovery requires a restart: discard all in-memory challenges.
    let app = make_app(
        temp.path().join("content"),
        &state,
        "http://localhost:8781".into(),
        "localhost".into(),
    )
    .unwrap();
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/articles",
            Some(&old_session),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/login/finish",
            Some(&old_flow_cookie),
            None,
            serde_json::json!({"id":pending["id"],"credential":old_assertion})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert!(recover(&state, &secret, &temp.path().join("replay")).is_err());
    let bootstrap = fs::read_to_string(outputs.join("bootstrap-token.txt")).unwrap();
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE bootstrap SET expires_at=0", [])
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/register/start",
            None,
            None,
            serde_json::json!({"bootstrap":bootstrap})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE bootstrap SET expires_at=?1", [now() + 600])
        .unwrap();

    let mut replacement = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let (status, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/register/start",
        None,
        None,
        serde_json::json!({"bootstrap":bootstrap}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    let credential = replacement
        .do_registration(
            origin.clone(),
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    let finish = serde_json::json!({"id":flow["id"],"credential":credential,"name":"Disposable replacement"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/register/finish",
            Some(&cookie),
            None,
            finish.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/register/finish",
            Some(&cookie),
            None,
            finish
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM bootstrap", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );

    let (_, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/login/start",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    let cookie = session_cookie(&headers, FLOW_COOKIE);
    assert!(
        old_key
            .do_authentication(
                origin.clone(),
                serde_json::from_value(flow["options"].clone()).unwrap()
            )
            .is_err()
    );
    let credential = replacement
        .do_authentication(
            origin,
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    let (status, headers, _) = call(
        &app,
        "POST",
        "/api/auth/login/finish",
        Some(&cookie),
        None,
        serde_json::json!({"id":flow["id"],"credential":credential}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let session = session_cookie(&headers, SESSION_COOKIE);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/articles",
            Some(&session),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn editorial_pages_revision_restore_and_trash_are_durable() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (status, _, page) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"kind":"page"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["metadata"]["kind"], "page");
    assert_eq!(page["metadata"]["categories"], serde_json::json!([]));
    let id = page["metadata"]["id"].as_str().unwrap();
    let path = format!("/api/articles/{id}");
    let mut payload = serde_json::json!({"revision":page["revision"],"title":"Page one","html":"<p>First version</p>","permalink":"/test-page/","categories":["artigos"],"tags":["Espírito","Filosofia","Espírito"],"featured_image":null,"featured_image_alt":"","featured_image_caption":"","published_local":"2026-10-22T15:00:00"});
    let (status, _, saved) = call(
        &app,
        "PUT",
        &path,
        Some(&cookie),
        Some(&csrf),
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["metadata"]["categories"], serde_json::json!([]));
    assert_eq!(saved["metadata"]["tags"], serde_json::json!([]));
    payload["revision"] = saved["revision"].clone();
    payload["title"] = "Page two".into();
    payload["html"] = "<p>Second version</p>".into();
    let (_, _, second) = call(&app, "PUT", &path, Some(&cookie), Some(&csrf), payload).await;
    let (status, _, history) = call(
        &app,
        "GET",
        &format!("{path}/revisions"),
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(history["revisions"].as_array().unwrap().len(), 3);
    let (status, _, restored) = call(
        &app,
        "POST",
        &format!("{path}/restore"),
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"revision":second["revision"],"from":saved["revision"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["html"], "<p>First version</p>");
    assert_ne!(restored["revision"], saved["revision"]);
    assert_eq!(
        call(
            &app,
            "POST",
            &format!("{path}/restore"),
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"revision":second["revision"],"from":saved["revision"]})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, _, trashed) = call(
        &app,
        "POST",
        &format!("{path}/trash"),
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"revision":restored["revision"],"trashed":true}),
    )
    .await;
    assert_eq!(trashed["trashed"], true);
    let root = app.store.lock().unwrap().root.clone();
    assert!(Store::open(root.clone()).unwrap().entries[id].trashed);
    let (_, _, untrashed) = call(
        &app,
        "POST",
        &format!("{path}/trash"),
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"revision":trashed["revision"],"trashed":false}),
    )
    .await;
    assert_eq!(untrashed["trashed"], false);
    assert!(!Store::open(root).unwrap().entries[id].trashed);
    assert_eq!(
        call(
            &app,
            "POST",
            &format!("{path}/trash"),
            Some(&cookie),
            None,
            serde_json::json!({"revision":untrashed["revision"],"trashed":true})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn categories_crud_checks_conflicts_usage_and_persists_catalog() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (_, _, catalog) = call(
        &app,
        "GET",
        "/api/categories",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let create = serde_json::json!({"revision":catalog["revision"],"name":"New category","slug":"new-category"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/categories",
            Some(&cookie),
            Some(&csrf),
            create.clone()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/categories",
            Some(&cookie),
            Some(&csrf),
            create
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, _, catalog) = call(
        &app,
        "GET",
        "/api/categories",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let rename =
        serde_json::json!({"revision":catalog["revision"],"name":"Renamed","slug":"changed-slug"});
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/categories/new-category",
            Some(&cookie),
            Some(&csrf),
            rename
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(
            &app,
            "PUT",
            "/api/categories/new-category",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"revision":catalog["revision"],"name":"Renamed"})
        )
        .await
        .0,
        StatusCode::OK
    );
    let root = app.store.lock().unwrap().root.clone();
    assert!(
        Store::open(root.clone())
            .unwrap()
            .site
            .categories
            .iter()
            .any(|c| c.name == "Renamed")
    );
    let (_, _, catalog) = call(
        &app,
        "GET",
        "/api/categories",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(
        call(
            &app,
            "DELETE",
            "/api/categories/artigos",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"revision":catalog["revision"]})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &app,
            "DELETE",
            "/api/categories/new-category",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"revision":catalog["revision"]})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(Store::open(root).unwrap().site.categories.len(), 1);
}

#[tokio::test]
async fn automatic_permalinks_normalize_check_collisions_and_recheck_on_save() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/articles/wp-1/permalink",
        None,
        None,
        serde_json::json!({"title":"Teste"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/articles/wp-1/permalink",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"title":"Teste"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST); // Published URLs stay immutable.
    let (_, _, first) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    let (_, _, second) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    let id = first["metadata"]["id"].as_str().unwrap();
    let route = format!("/api/articles/{id}/permalink");
    let (status, _, suggestion) = call(
        &app,
        "POST",
        &route,
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"title":"Téste de Artigo!!!"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(suggestion["permalink"], "/artigos/teste-de-artigo/");
    let (_, _, duplicate) = call(
        &app,
        "POST",
        &route,
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"title":"Original"}),
    )
    .await;
    let duplicate_path = duplicate["permalink"].as_str().unwrap();
    assert!(duplicate_path.starts_with("/artigos/original-"));
    assert_eq!(duplicate_path.len(), "/artigos/original-".len() + 7);
    let (_, _, repeated) = call(
        &app,
        "POST",
        &route,
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"title":"Original","current":duplicate_path}),
    )
    .await;
    assert_eq!(duplicate, repeated);
    let mut saved_paths = Vec::new();
    for document in [&first, &second] {
        let payload = serde_json::json!({"revision":document["revision"],"title":"Teste de Artigo","html":"<p>Body</p>","permalink":"/artigos/teste-de-artigo/","auto_permalink":true,"categories":["artigos"],"featured_image":null,"featured_image_alt":"","featured_image_caption":"","published_local":"2026-10-23T15:00:00"});
        let (status, _, saved) = call(
            &app,
            "PUT",
            &format!(
                "/api/articles/{}",
                document["metadata"]["id"].as_str().unwrap()
            ),
            Some(&cookie),
            Some(&csrf),
            payload,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        saved_paths.push(saved["metadata"]["permalink"].as_str().unwrap().to_string());
    }
    assert_eq!(saved_paths[0], "/artigos/teste-de-artigo/");
    assert_ne!(saved_paths[0], saved_paths[1]);
    assert!(saved_paths[1].starts_with("/artigos/teste-de-artigo-"));
    let store = app.store.lock().unwrap();
    let doc = store.entries.get(id).unwrap();
    assert_eq!(
        permalinks::available(&store, doc, "Teste de Artigo", Some(&saved_paths[0])).unwrap(),
        saved_paths[0]
    );
}

#[tokio::test]
async fn automatic_permalinks_reserve_redirects_attachments_trash_and_published_history() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let (_, _, draft) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    let id = draft["metadata"]["id"].as_str().unwrap();
    let (status, _, _) = call(
        &app,
        "POST",
        &format!("/api/articles/{id}/permalink"),
        Some(&cookie),
        None,
        serde_json::json!({"title":"Blocked"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let mut store = app.store.lock().unwrap();
    store
        .site
        .redirects
        .insert("/artigos/redirect/".into(), "/artigos/original/".into());
    store.site.observed_paths.push("/artigos/observed/".into());
    store.entries.get_mut("wp-1").unwrap().trashed = true;
    write_json(&store.root.join("attachments.json"),&serde_json::json!([{"id":"2","parent":"1","title":"Attachment","path":"/uploads/a.jpg","alt":"","caption":"","description":"","permalink":"/artigos/attachment/"}])).unwrap();
    let old = store.root.join("editorial/purged-entry");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("published-path"), "/artigos/history/").unwrap();
    let document = store.entries.get(id).unwrap();
    for title in ["redirect", "observed", "attachment", "original", "history"] {
        let suggested = permalinks::available(&store, document, title, None).unwrap();
        assert!(
            suggested.starts_with(&format!("/artigos/{title}-")),
            "{suggested}"
        );
    }
    let mut page = document.clone();
    page.metadata.kind = "page".into();
    assert_eq!(
        permalinks::available(&store, &page, "Minha Página", None).unwrap(),
        "/minha-pagina/"
    );
    assert!(
        permalinks::available(&store, &page, "Feed", None)
            .unwrap()
            .starts_with("/feed-")
    );
}

#[tokio::test]
async fn homepage_settings_require_auth_csrf_sanitize_and_preserve_private_drafts() {
    let (temp, app) = fixture();
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/homepage",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (cookie, csrf) = authenticated(&app);
    let (_, _, settings) = call(
        &app,
        "GET",
        "/api/homepage",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let payload = serde_json::json!({"revision":settings["revision"],"html":"<p>Sidebar <strong>HTML</strong></p><script>evil()</script><img src='/uploads/a.png' onerror='evil()'>"});
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/homepage",
        Some(&cookie),
        None,
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, saved) = call(
        &app,
        "PUT",
        "/api/homepage",
        Some(&cookie),
        Some(&csrf),
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = saved["html"].as_str().unwrap();
    assert!(text.contains("<strong>HTML</strong>"));
    assert!(!text.contains("evil"));
    let (status, _, _) = call(
        &app,
        "PUT",
        "/api/homepage",
        Some(&cookie),
        Some(&csrf),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let root = temp.path().join("content");
    assert_eq!(
        Store::open(root.clone())
            .unwrap()
            .site
            .homepage_sidebar_html,
        text
    );
    assert!(
        read_site(&root.join("site.json"))
            .unwrap()
            .homepage_sidebar_html
            .is_empty()
    );
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/homepage/publish",
        Some(&cookie),
        None,
        serde_json::json!({"revision":saved["revision"],"expected_active":"baseline"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn passkey_removal_requires_confirmation_fresh_auth_and_keeps_the_last_key() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    {
        let db = app.db.lock().unwrap();
        for id in ["key-a", "key-b"] {
            db.execute(
                "INSERT INTO credentials VALUES(?1,?1,'{}',?2)",
                params![id, now()],
            )
            .unwrap();
        }
    }
    let a = format!("/api/credentials/{}/remove", digest("key-a"));
    let b = format!("/api/credentials/{}/remove", digest("key-b"));
    let confirm = serde_json::json!({"confirmation":"REMOVER PASSKEY"});
    assert_eq!(
        call(&app, "POST", &a, None, None, confirm.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "POST", &a, Some(&cookie), None, confirm.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            &a,
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"confirmation":""})
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE sessions SET auth_at=?1", [now() - 301])
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            &a,
            Some(&cookie),
            Some(&csrf),
            confirm.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE sessions SET auth_at=?1", [now()])
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/credentials/missing/remove",
            Some(&cookie),
            Some(&csrf),
            confirm.clone()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (one, two) = tokio::join!(
        call(
            &app,
            "POST",
            &a,
            Some(&cookie),
            Some(&csrf),
            confirm.clone()
        ),
        call(&app, "POST", &b, Some(&cookie), Some(&csrf), confirm)
    );
    assert!(matches!(
        (one.0, two.0),
        (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
    ));
    let db = app.db.lock().unwrap();
    assert_eq!(count_credentials(&db).unwrap(), 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM audit WHERE event='passkey_removed'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn removed_real_passkey_loses_access_and_remaining_key_still_signs_in() {
    let (_temp, app) = fixture();
    let origin = url::Url::parse("http://localhost:8781").unwrap();
    let mut first = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let mut second = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let mut cookie = String::new();
    let mut csrf = String::new();
    for (i, auth) in [&mut first, &mut second].into_iter().enumerate() {
        let (_, headers, flow) = call(
            &app,
            "POST",
            "/api/auth/register/start",
            if i == 0 { None } else { Some(&cookie) },
            if i == 0 { None } else { Some(&csrf) },
            serde_json::json!({"bootstrap":"a".repeat(64)}),
        )
        .await;
        let flow_cookie = format!("{}; {}", cookie, session_cookie(&headers, FLOW_COOKIE));
        let credential = auth
            .do_registration(
                origin.clone(),
                serde_json::from_value(flow["options"].clone()).unwrap(),
            )
            .unwrap();
        let (status,headers,response)=call(&app,"POST","/api/auth/register/finish",Some(&flow_cookie),if i==0 {None}else{Some(&csrf)},serde_json::json!({"id":flow["id"],"credential":credential,"name":format!("Device {i}")})).await;
        assert_eq!(status, StatusCode::OK);
        cookie = session_cookie(&headers, SESSION_COOKIE);
        csrf = response["csrf"].as_str().unwrap().to_owned();
    }
    let (_, _, keys) = call(
        &app,
        "GET",
        "/api/credentials",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    let handle = keys["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == "Device 0")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    assert_eq!(handle.len(), 64);
    assert!(keys["credentials"][0].get("passkey").is_none());
    // A previously issued challenge must not authenticate a removed key.
    let (_, headers, pending) = call(
        &app,
        "POST",
        "/api/auth/login/start",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    let pending_cookie = session_cookie(&headers, FLOW_COOKIE);
    let signature = first
        .do_authentication(
            origin.clone(),
            serde_json::from_value(pending["options"].clone()).unwrap(),
        )
        .unwrap();
    let (other_cookie, _) = authenticated(&app);
    let (status, _, result) = call(
        &app,
        "POST",
        &format!("/api/credentials/{handle}/remove"),
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"confirmation":"REMOVER PASSKEY"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["remaining"], 1);
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/session",
            Some(&other_cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/session",
            Some(&cookie),
            None,
            serde_json::json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/login/finish",
            Some(&pending_cookie),
            None,
            serde_json::json!({"id":pending["id"],"credential":signature})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (_, headers, flow) = call(
        &app,
        "POST",
        "/api/auth/login/start",
        None,
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(
        flow["options"]["publicKey"]["allowCredentials"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let signature = second
        .do_authentication(
            origin,
            serde_json::from_value(flow["options"].clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/auth/login/finish",
            Some(&session_cookie(&headers, FLOW_COOKIE)),
            None,
            serde_json::json!({"id":flow["id"],"credential":signature})
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn image_purge_requires_trash_confirmation_and_preserves_referenced_media() {
    let (temp, app) = fixture();
    let root = temp.path().join("content");
    let (cookie, csrf) = authenticated(&app);
    for name in ["free", "draft", "history", "sidebar"] {
        fs::write(root.join(format!("media/uploads/{name}.png")), b"image").unwrap();
        library::uploaded(&root, &format!("/uploads/{name}.png"), name).unwrap();
    }
    fs::create_dir_all(root.join("media/wp-content/uploads")).unwrap();
    fs::write(
        root.join("media/wp-content/uploads/imported.png"),
        b"imported",
    )
    .unwrap();
    let draft = root.join("editorial/test/versions/prior");
    fs::create_dir_all(&draft).unwrap();
    fs::write(draft.join("body.html"), "<img src='/uploads/history.png'>").unwrap();
    fs::write(
        root.join("editorial/site.json"),
        r#"{"homepage_sidebar_html":"<img src='/uploads/sidebar.png'>"}"#,
    )
    .unwrap();
    app.store.lock().unwrap().site.homepage_sidebar_html =
        "<img src='/uploads/sidebar.png'>".into();
    app.store
        .lock()
        .unwrap()
        .entries
        .get_mut("wp-1")
        .unwrap()
        .html = "<img src='/uploads/draft.png'>".into();
    // Store entries may include an unsaved in-memory fixture; a saved draft has its own immutable version.
    fs::write(
        root.join("articles/wp-1/body.html"),
        "<img src='/uploads/draft.png'>",
    )
    .unwrap();
    write_json(&draft.join("metadata.json"), &serde_json::json!({"id":"test","kind":"page","title":"Página de histórico","permalink":"/historico/"})).unwrap();
    fs::write(
        root.join("articles/wp-1/wordpress-source.html"),
        "<img src='/wp-content/uploads/imported.png'>",
    )
    .unwrap();
    let list = call(
        &app,
        "GET",
        "/api/library",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await
    .2;
    let payload = serde_json::json!({"path":"/uploads/free.png","revision":list["revision"],"confirmation":"EXCLUIR IMAGEM"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/library/purge",
            None,
            None,
            payload.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/library/purge",
            Some(&cookie),
            None,
            payload.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/library/purge",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut revision = list["revision"].clone();
    for path in [
        "/uploads/draft.png",
        "/uploads/history.png",
        "/uploads/sidebar.png",
        "/wp-content/uploads/imported.png",
        "/uploads/free.png",
    ] {
        let (status,_,updated)=call(&app,"PUT","/api/library",Some(&cookie),Some(&csrf),serde_json::json!({"path":path,"revision":revision,"alt":"","caption":"","deleted":true})).await;
        assert_eq!(status, StatusCode::OK);
        revision = updated["revision"].clone();
        if path == "/uploads/draft.png" || path == "/uploads/sidebar.png" {
            let (status, _, blocked) = call(&app,"POST","/api/library/purge",Some(&cookie),Some(&csrf),serde_json::json!({"path":path,"revision":revision,"confirmation":"EXCLUIR IMAGEM"})).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert!(blocked["references"].as_array().unwrap().iter().any(|u| {
                if path.contains("draft") {
                    u["title"] == "Original"
                } else {
                    u["kind"] == "settings"
                }
            }));
        } else if path != "/uploads/free.png" {
            let (status, _, result) = call(&app,"POST","/api/library/purge",Some(&cookie),Some(&csrf),serde_json::json!({"path":path,"revision":revision,"confirmation":"EXCLUIR IMAGEM"})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(result["retained_for_history"], true);
            assert!(
                root.join("media")
                    .join(path.trim_start_matches('/'))
                    .exists()
            );
            for view in ["/api/library", "/api/library?deleted=true"] {
                let list = call(
                    &app,
                    "GET",
                    view,
                    Some(&cookie),
                    None,
                    serde_json::json!({}),
                )
                .await
                .2;
                assert!(
                    list["images"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|image| image["path"] != path)
                );
                revision = list["revision"].clone();
            }
            let status=call(&app,"PUT","/api/library",Some(&cookie),Some(&csrf),serde_json::json!({"path":path,"revision":revision,"alt":"","caption":"","deleted":false})).await.0;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    let mut payload =
        serde_json::json!({"path":"/uploads/free.png","revision":revision,"confirmation":"wrong"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/library/purge",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    payload["confirmation"] = "EXCLUIR IMAGEM".into();
    payload["revision"] = "stale".into();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/library/purge",
            Some(&cookie),
            Some(&csrf),
            payload.clone()
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    payload["revision"] = revision;
    let (status, _, result) = call(
        &app,
        "POST",
        "/api/library/purge",
        Some(&cookie),
        Some(&csrf),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["deleted"], true);
    assert!(!root.join("media/uploads/free.png").exists());
    let removed = call(
        &app,
        "GET",
        "/api/library?deleted=true",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await
    .2;
    assert!(
        !removed["images"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["path"] == "/uploads/free.png")
    );
}

#[tokio::test]
async fn unchanged_saved_revisions_are_not_drafts_but_real_edits_are() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let mut payload = serde_json::json!({"revision":app.store.lock().unwrap().entries["wp-1"].revision,"title":"Original","html":"<p>Original body</p>","permalink":"/artigos/original/","published_local":"2026-10-16T15:00:00","categories":["artigos"],"featured_image":null,"featured_image_alt":"","featured_image_caption":""});
    for (body, expected) in [
        ("<p>Original body</p>", false),
        ("<p>Unpublished edit</p>", true),
        ("<p>Original body</p>", false),
    ] {
        payload["html"] = body.into();
        let (status, _, doc) = call(
            &app,
            "PUT",
            "/api/articles/wp-1",
            Some(&cookie),
            Some(&csrf),
            payload.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(doc["has_saved_draft"], expected);
        assert_eq!(doc["metadata"]["status"], "draft");
        payload["revision"] = doc["revision"].clone();
        let (_, _, list) = call(
            &app,
            "GET",
            "/api/articles",
            Some(&cookie),
            None,
            serde_json::json!({}),
        )
        .await;
        assert_eq!(list["entries"][0]["has_saved_draft"], expected);
    }
    let root = app.store.lock().unwrap().root.clone();
    let reopened = Store::open(root).unwrap();
    assert!(!reopened.entries["wp-1"].has_saved_draft);
}

#[test]
fn publication_comparison_ignores_bookkeeping_but_includes_article_metadata() {
    let (_temp, app) = fixture();
    let store = app.store.lock().unwrap();
    let doc = &store.entries["wp-1"];
    let original = publication_fingerprint(&doc.metadata, &doc.html, &store.site.base_url).unwrap();
    let mut m = doc.metadata.clone();
    m.status = "draft".into();
    m.modified_at = Some(Utc::now().to_rfc3339());
    m.featured_image_alt = Some("".into());
    m.published_at = Some("2026-10-16T18:00:00Z".into());
    assert_eq!(
        publication_fingerprint(&m, &doc.html, &store.site.base_url).unwrap(),
        original
    );
    for field in ["title", "date", "categories", "image"] {
        let mut changed = m.clone();
        match field {
            "title" => changed.title = "Changed".into(),
            "date" => changed.original_published_local = "2026-10-17 15:00:00".into(),
            "categories" => changed.categories = vec![],
            _ => changed.featured_image = Some("/uploads/changed.jpg".into()),
        };
        assert_ne!(
            publication_fingerprint(&changed, &doc.html, &store.site.base_url).unwrap(),
            original
        );
    }
}

#[tokio::test]
async fn publication_delete_requires_authenticated_csrf_session() {
    let (_temp, app) = fixture();
    let (cookie, _csrf) = authenticated(&app);
    let payload = serde_json::json!({"release":"old","expected_active":"current"});
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/deployments/delete",
            None,
            None,
            payload.clone()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/deployments/delete",
            Some(&cookie),
            None,
            payload
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}
#[test]
fn image_encoding_limit_is_enforced_before_allocating_oversized_output() {
    use std::io::{Seek, SeekFrom, Write};
    let mut output = BoundedImageOutput {
        inner: Cursor::new(Vec::new()),
        limit: 16,
    };
    output.write_all(b"small").unwrap();
    assert!(output.write_all(&[0; 32]).is_err());
    assert_eq!(output.inner.get_ref().len(), 5);
    assert!(output.seek(SeekFrom::Start(17)).is_err());
    assert!(output.seek(SeekFrom::Current(-6)).is_err());
    output.seek(SeekFrom::Start(16)).unwrap();
    assert!(output.write_all(b"x").is_err());
}

#[test]
fn heavy_upload_and_publish_jobs_share_a_single_admission_slot() {
    let (_temp, app) = fixture();
    assert!(Arc::ptr_eq(&app.upload_slots, &app.publish_slots));
    let permit = app.upload_slots.clone().try_acquire_owned().unwrap();
    assert!(app.publish_slots.clone().try_acquire_owned().is_err());
    drop(permit);
    assert!(app.publish_slots.clone().try_acquire_owned().is_ok());
}

#[tokio::test]
async fn native_publication_uses_configured_prefix_timezone_and_category_order() {
    let (_temp, app) = fixture();
    {
        let mut store = app.store.lock().unwrap();
        store.site.article_path_prefix = "/journal/posts/".into();
        store.site.timezone = "Asia/Tokyo".into();
        store.site.categories.insert(
            0,
            crate::model::Category {
                id: "9".into(),
                name: "Notes".into(),
                slug: "notes".into(),
                parent: "0".into(),
            },
        );
    }
    let (cookie, csrf) = authenticated(&app);
    let (status, _, doc) = call(
        &app,
        "POST",
        "/api/articles",
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        doc["metadata"]["permalink"]
            .as_str()
            .unwrap()
            .starts_with("/journal/posts/")
    );
    assert_eq!(doc["metadata"]["categories"][0], "notes");
    let id = doc["metadata"]["id"].as_str().unwrap();
    let (status, _, suggestion) = call(
        &app,
        "POST",
        &format!("/api/articles/{id}/permalink"),
        Some(&cookie),
        Some(&csrf),
        serde_json::json!({"title":"A new title"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(suggestion["permalink"], "/journal/posts/a-new-title/");
    let (_, _, session) = call(
        &app,
        "GET",
        "/api/session",
        Some(&cookie),
        None,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(session["site"]["timezone"], "Asia/Tokyo");
    assert_eq!(session["site"]["article_path_prefix"], "/journal/posts/");
    assert_eq!(
        app.store.lock().unwrap().entries["wp-1"]
            .metadata
            .permalink
            .as_deref(),
        Some("/artigos/original/")
    );
}

#[tokio::test]
async fn bearer_article_workflow_and_key_revocation() {
    use serde_json::json;
    let (temp, p, content, _) = publishing::publishing_tests::setup();
    let state = temp.path().join("state");
    write_json(&state.join("publishing.json"), &p).unwrap();
    let app = make_app(
        content,
        &state,
        "http://localhost:8781".into(),
        "localhost".into(),
    )
    .unwrap();
    let (cookie, csrf) = authenticated(&app);
    let name = json!({"name":"Editor"});
    assert_eq!(
        call(&app, "POST", "/api/keys", Some(&cookie), None, name.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (_, _, key) = call(&app, "POST", "/api/keys", Some(&cookie), Some(&csrf), name).await;
    let secret = key["token"].as_str().unwrap();
    let (_, _, list) = call(&app, "GET", "/api/keys", Some(&cookie), None, json!({})).await;
    assert_eq!(list["keys"][0]["id"], key["id"]);
    assert!(!list.to_string().contains(secret));
    assert!(!list.to_string().contains(&digest(secret)));

    async fn send(
        app: &Shared,
        method: &str,
        path: &str,
        token: &str,
        body: impl Into<Body>,
        mime: &str,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:8781")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", mime)
            .body(body.into())
            .unwrap();
        let response = router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1000000).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }
    let mime = "application/json";
    let articles = "/api/v1/articles";
    assert_eq!(
        call(
            &app,
            "POST",
            articles,
            Some(&cookie),
            Some(&csrf),
            json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&app, "GET", "/api/keys", secret, "", mime).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, draft) = send(&app, "POST", articles, secret, "", mime).await;
    assert_eq!(status, StatusCode::CREATED);
    let path = format!("{articles}/{}", draft["metadata"]["id"].as_str().unwrap());
    let mut image = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let mut body=b"--test\r\nContent-Disposition: form-data; name=\"image\"; filename=\"art.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
    body.extend(image.into_inner());
    body.extend_from_slice(b"\r\n--test--\r\n");
    let (status, upload) = send(
        &app,
        "POST",
        "/api/v1/images",
        secret,
        body,
        "multipart/form-data; boundary=test",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{upload}");
    let edit=json!({"revision":draft["revision"],"title":"API article","html":"<p>Body</p><script>evil()</script>","auto_permalink":true,
        "published_local":draft["metadata"]["original_published_local"],"categories":["artigos"],"featured_image":upload["path"],"featured_image_alt":"Art","featured_image_caption":""}).to_string();
    let (status, saved) = send(&app, "PUT", &path, secret, edit.clone(), mime).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        send(&app, "PUT", &path, secret, edit, mime).await.0,
        StatusCode::CONFLICT
    );
    let preview_path = format!("{path}/preview");
    let (_, preview) = send(&app, "GET", &preview_path, secret, "", mime).await;
    assert_eq!(preview["revision"], saved["revision"]);
    assert_eq!(preview["expected_active"], "baseline");
    let html = preview["html"].as_str().unwrap();
    assert!(!html.contains("evil()"));
    let media = html
        .split("http://localhost:8781/preview/media/")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let media = format!("/preview/media/{media}");
    assert_eq!(
        call(&app, "GET", &media, None, None, json!({})).await.0,
        StatusCode::OK
    );
    let stale = json!({"revision":preview["revision"],"expected_active":"stale"});
    assert_eq!(
        send(
            &app,
            "POST",
            &format!("{path}/publish"),
            secret,
            stale.to_string(),
            mime
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let publish =
        json!({"revision":preview["revision"],"expected_active":preview["expected_active"]});
    let (status, release) = send(
        &app,
        "POST",
        &format!("{path}/publish"),
        secret,
        publish.to_string(),
        mime,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{release}");
    assert_eq!(release["active"], p.active().unwrap());
    let revoke = format!("/api/keys/{}", key["id"].as_str().unwrap());
    assert_eq!(
        call(
            &app,
            "DELETE",
            &revoke,
            Some(&cookie),
            Some(&csrf),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, "GET", &preview_path, secret, "", mime).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", &media, None, None, json!({})).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn api_key_creation_requires_recent_login_and_same_origin() {
    let (_temp, app) = fixture();
    let (cookie, csrf) = authenticated(&app);
    let request = Request::builder()
        .method("POST")
        .uri("/api/keys")
        .header("host", "localhost:8781")
        .header("cookie", &cookie)
        .header("x-csrf-token", &csrf)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"Editor"}"#))
        .unwrap();
    assert_eq!(
        router(app.clone()).oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    app.db
        .lock()
        .unwrap()
        .execute("UPDATE sessions SET auth_at=?1", [now() - 301])
        .unwrap();
    assert_eq!(
        call(
            &app,
            "POST",
            "/api/keys",
            Some(&cookie),
            Some(&csrf),
            serde_json::json!({"name":"Editor"})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn dot_oauth_and_reviewed_publication() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::{Value, json};
    async fn send(app: &Shared, path: &str, body: String, key: &str) -> Value {
        let mime = if path == "/oauth/token" {
            "application/x-www-form-urlencoded"
        } else {
            "application/json"
        };
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost:8781")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", mime)
            .body(Body::from(body))
            .unwrap();
        let res = router(app.clone()).oneshot(req).await.unwrap();
        let data = to_bytes(res.into_body(), 2000000).await.unwrap();
        serde_json::from_slice(&data)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&data)))
    }
    async fn tool(app: &Shared, key: &str, name: &str, args: Value) -> Value {
        send(app,"/mcp",json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string(),key).await["result"].clone()
    }
    let (tmp, p, content, _) = publishing::publishing_tests::setup();
    let state = tmp.path().join("state");
    write_json(&state.join("publishing.json"), &p).unwrap();
    let app = make_app(
        content,
        &state,
        "http://localhost:8781".into(),
        "localhost".into(),
    )
    .unwrap();
    let (cookie, csrf) = authenticated(&app);
    let list = send(
        &app,
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
        "",
    )
    .await;
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 5);
    assert!(
        tool(&app, "", "create_draft", json!({})).await["_meta"]["mcp/www_authenticate"].is_array()
    );
    let callback = "https://chatgpt.com/connector_platform_oauth_redirect";
    let registration = send(
        &app,
        "/oauth/register",
        json!({"redirect_uris":[callback]}).to_string(),
        "",
    )
    .await;
    let client = registration["client_id"].as_str().unwrap();
    let verifier = token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let consent = format!(
        "/api/dot/consent?client_id={client}&resource=http://localhost:8781/mcp&response_type=code&redirect_uri={callback}&state=test&code_challenge={challenge}&code_challenge_method=S256&scope=articles"
    );
    let yes = json!({"allow":true});
    assert_eq!(
        call(&app, "POST", &consent, Some(&cookie), None, yes.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "POST",
            &consent.replace(callback, "https://other.example"),
            Some(&cookie),
            Some(&csrf),
            yes.clone()
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (_, _, response) = call(&app, "POST", &consent, Some(&cookie), Some(&csrf), yes).await;
    let redir = url::Url::parse(response["redirect"].as_str().unwrap()).unwrap();
    let code = redir.query_pairs().find(|(k, _)| k == "code").unwrap().1;
    let exchange = format!(
        "client_id={client}&grant_type=authorization_code&code={code}&redirect_uri={callback}&code_verifier={verifier}"
    );
    assert_eq!(
        send(
            &app,
            "/oauth/token",
            exchange.replace(&verifier, &token()),
            ""
        )
        .await["error"],
        "invalid_grant"
    );
    let auth = send(&app, "/oauth/token", exchange.clone(), "").await;
    assert_eq!(
        send(&app, "/oauth/token", exchange, "").await["error"],
        "invalid_grant"
    );
    let first = auth["access_token"].as_str().unwrap();
    let created = tool(&app, first, "create_draft", json!({})).await;
    let doc = &created["structuredContent"];
    let id = &doc["metadata"]["id"];
    let refresh = format!(
        "client_id={client}&grant_type=refresh_token&refresh_token={}",
        auth["refresh_token"].as_str().unwrap()
    );
    let rotated = send(&app, "/oauth/token", refresh.clone(), "").await;
    assert_eq!(
        send(&app, "/oauth/token", refresh, "").await["error"],
        "invalid_grant"
    );
    let key = rotated["access_token"].as_str().unwrap();
    assert_eq!(
        tool(&app, first, "create_draft", json!({})).await["isError"],
        true
    );
    let edit = tool(
        &app,
        key,
        "update_article",
        json!({"id":id,"revision":doc["revision"],"title":"Dot test","html":"<p>Hello!</p>"}),
    )
    .await;
    assert_eq!(edit["isError"], false, "{edit}");
    let preview = tool(&app, key, "preview_article", json!({"id":id})).await;
    let review = preview["structuredContent"]["review_id"].as_str().unwrap();
    let args = json!({"id":id,"review_id":review});
    assert_eq!(
        tool(&app, key, "publish_article", args.clone()).await["isError"],
        true
    );
    let path = format!("/api/dot/review/{review}");
    let (_, _, page) = call(&app, "POST", &path, Some(&cookie), Some(&csrf), json!({})).await;
    assert!(page["html"].as_str().unwrap().contains("Hello!"));
    let approve = json!({"approve":true,"revision":page["revision"]});
    assert_eq!(
        call(&app, "POST", &path, None, None, approve.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "POST", &path, Some(&cookie), Some(&csrf), approve)
            .await
            .2["approved"],
        true
    );
    let release = tool(&app, key, "publish_article", args.clone()).await;
    assert_eq!(release["isError"], false, "{release}");
    assert_ne!(p.active().unwrap(), "baseline");
    assert_eq!(
        tool(&app, key, "publish_article", args).await["isError"],
        true
    );
    let keys = call(&app, "GET", "/api/keys", Some(&cookie), None, json!({}))
        .await
        .2;
    let path = format!("/api/keys/{}", keys["keys"][0]["id"].as_str().unwrap());
    assert_eq!(
        call(&app, "DELETE", &path, Some(&cookie), Some(&csrf), json!({}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        tool(&app, key, "create_draft", json!({})).await["isError"],
        true
    );
    assert_eq!(
        send(
            &app,
            "/oauth/token",
            format!(
                "client_id={client}&grant_type=refresh_token&refresh_token={}",
                rotated["refresh_token"].as_str().unwrap()
            ),
            ""
        )
        .await["error"],
        "invalid_grant"
    );
}
