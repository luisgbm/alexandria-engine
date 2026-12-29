use super::*;
use axum::Extension;
use serde_json::{Value, json};

pub(super) async fn list(State(app): State<Shared>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    app.session(&headers, false)?;
    let db = app.db.lock().unwrap();
    let mut stmt = db
        .prepare("SELECT id,name,created_at FROM api_keys WHERE id NOT IN (SELECT key_id FROM dot_grants WHERE refresh_until IS NULL OR refresh_until <= unixepoch()) ORDER BY created_at DESC,id")
        .map_err(anyhow::Error::from)?;
    let keys = stmt
        .query_map([], |row| {
            Ok(json!({
                "id":row.get::<_,String>(0)?,
                "name":row.get::<_,String>(1)?,
                "created_at":row.get::<_,i64>(2)?
            }))
        })
        .map_err(anyhow::Error::from)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(anyhow::Error::from)?;
    Ok(Json(json!({"keys":keys})))
}

#[derive(Deserialize)]
pub(super) struct KeyName {
    name: String,
}

pub(super) async fn generate(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(input): Json<KeyName>,
) -> ApiResult<Json<Value>> {
    let session = app.session(&headers, true)?;
    if now() - session.auth_at > 300 {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Entre novamente para gerar uma chave de API.".into(),
        ));
    }
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(bad("Informe um nome de até 100 caracteres."));
    }
    let id = Uuid::new_v4().simple().to_string();
    let secret = format!("alex_{}", token());
    let mut db = app.db.lock().unwrap();
    let tx = db.transaction().map_err(anyhow::Error::from)?;
    tx.execute(
        "INSERT INTO api_keys(id,name,token_hash,created_at) VALUES(?1,?2,?3,?4)",
        params![id, name, digest(&secret), now()],
    )
    .map_err(anyhow::Error::from)?;
    audit(&tx, "api_key_created", &id)?;
    tx.commit().map_err(anyhow::Error::from)?;
    Ok(Json(json!({"id":id,"token":secret})))
}

pub(super) async fn revoke(
    State(app): State<Shared>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> ApiResult<Json<Value>> {
    app.session(&headers, true)?;
    let mut db = app.db.lock().unwrap();
    let tx = db.transaction().map_err(anyhow::Error::from)?;
    if tx
        .execute("DELETE FROM api_keys WHERE id=?1", [&id])
        .map_err(anyhow::Error::from)?
        == 0
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Chave não encontrada.".into(),
        ));
    }
    audit(&tx, "api_key_revoked", &id)?;
    tx.commit().map_err(anyhow::Error::from)?;
    Ok(Json(json!({"ok":true})))
}

#[derive(Clone)]
pub(super) struct Key {
    pub(super) id: String,
    pub(super) hash: String,
}

pub(super) fn authenticate(app: &App, headers: &HeaderMap) -> Result<Option<Key>> {
    let mut values = headers.get_all("authorization").iter();
    let Some((scheme, secret)) = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
    else {
        return Ok(None);
    };
    if values.next().is_some()
        || !scheme.eq_ignore_ascii_case("Bearer")
        || !secret.starts_with("alex_")
    {
        return Ok(None);
    }
    let hash = digest(secret);
    let db = app.db.lock().unwrap();
    let id = db
        .query_row(
            "SELECT id FROM api_keys WHERE token_hash=?1",
            [&hash],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(id.map(|id| Key { id, hash }))
}

async fn bearer(
    State(app): State<Shared>,
    mut request: Request<Body>,
    next: Next,
) -> ApiResult<Response> {
    let Some(key) = authenticate(&app, request.headers())? else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            [("www-authenticate", "Bearer")],
            Json(json!({"error":"Chave de API ausente ou inválida."})),
        )
            .into_response());
    };
    request.extensions_mut().insert(key);
    Ok(next.run(request).await)
}

pub(super) fn routes(app: Shared) -> Router<Shared> {
    Router::new()
        .route("/api/v1/articles", post(create_draft))
        .route("/api/v1/images", post(upload))
        .route("/api/v1/articles/{id}", axum::routing::put(update_article))
        .route("/api/v1/articles/{id}/preview", get(preview_article))
        .route("/api/v1/articles/{id}/publish", post(publish_article))
        .route_layer(middleware::from_fn_with_state(app, bearer))
}

async fn create_draft(State(app): State<Shared>) -> ApiResult<(StatusCode, Json<Document>)> {
    Ok((
        StatusCode::CREATED,
        create_document(&app, Create { kind: None })?,
    ))
}
async fn upload(State(app): State<Shared>, multipart: Multipart) -> ApiResult<Json<Value>> {
    upload_image(app, multipart).await
}

pub(super) fn article(app: &App, id: &str) -> ApiResult<Document> {
    let store = app.store.lock().unwrap();
    store
        .entries
        .get(id)
        .filter(|d| d.metadata.kind == "post" && !d.trashed)
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Artigo não encontrado.".into()))
}

async fn update_article(
    State(app): State<Shared>,
    RoutePath(id): RoutePath<String>,
    Json(input): Json<Save>,
) -> ApiResult<Json<Document>> {
    article(&app, &id)?;
    save_document(&app, id, input)
}

pub(super) async fn preview_article(
    State(app): State<Shared>,
    Extension(key): Extension<Key>,
    RoutePath(id): RoutePath<String>,
) -> ApiResult<Json<Value>> {
    let doc = article(&app, &id)?;
    let m = doc.metadata;
    let Json(mut response) = render_preview(
        &app,
        key.hash,
        Preview {
            title: m.title,
            html: doc.html,
            featured_image: m.featured_image,
            featured_image_alt: m.featured_image_alt.unwrap_or_default(),
            featured_image_caption: m.featured_image_caption.unwrap_or_default(),
        },
    )?;
    response["revision"] = json!(doc.revision);
    response["expected_active"] = json!(app.publisher.as_ref().map(|p| p.active()).transpose()?);
    Ok(Json(response))
}

async fn publish_article(
    State(app): State<Shared>,
    Extension(key): Extension<Key>,
    RoutePath(id): RoutePath<String>,
    Json(input): Json<publishing::PublishInput>,
) -> ApiResult<Json<Value>> {
    article(&app, &id)?;
    publishing::publish_document(app, id, input, format!("api-key:{}", key.id)).await
}
