//! A single public ChatGPT client, with one fixed callback, audience and scope.
//! A grant belongs to an API-key row so revocation and recovery cascade to it.
use super::*;
use axum::Form;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

const CALLBACK: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const CLIENT: &str = "alexandria-chatgpt";
pub(super) const SCOPE: &str = "articles";

pub(super) fn routes() -> Router<Shared> {
    Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/api/dot/consent", post(consent))
        .route("/oauth/token", post(exchange))
        .layer(DefaultBodyLimit::max(16384))
}
async fn resource(State(app): State<Shared>) -> Json<Value> {
    Json(
        json!({"resource":format!("{}/mcp",app.origin),"authorization_servers":[app.origin],
        "bearer_methods_supported":["header"],"scopes_supported":[SCOPE]}),
    )
}
async fn metadata(State(app): State<Shared>) -> Json<Value> {
    let issuer = &app.origin;
    Json(
        json!({"issuer":issuer,"authorization_endpoint":format!("{issuer}/oauth/authorize"),
        "registration_endpoint":format!("{issuer}/oauth/register"),"token_endpoint":format!("{issuer}/oauth/token"),
        "response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],
        "scopes_supported":[SCOPE,"offline_access"],"token_endpoint_auth_methods_supported":["none"],
        "code_challenge_methods_supported":["S256"],"authorization_response_iss_parameter_supported":true}),
    )
}
fn error(code: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error":code}))).into_response()
}
async fn register(Json(body): Json<Value>) -> Response {
    // Registration is idempotent for the one supported software client.
    if body["redirect_uris"] != json!([CALLBACK]) {
        return error("invalid_redirect_uri");
    }
    (
        StatusCode::CREATED,
        Json(json!({"client_id":CLIENT,"redirect_uris":[CALLBACK],
        "token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],
        "response_types":["code"],"client_name":"ChatGPT","scope":"articles offline_access"})),
    )
        .into_response()
}
#[derive(Deserialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    state: String,
    resource: String,
    scope: Option<String>,
    code_challenge: String,
    code_challenge_method: String,
}
fn scope_ok(scope: Option<&str>) -> bool {
    scope.is_none_or(|s| {
        s.split_ascii_whitespace().any(|x| x == SCOPE)
            && s.split_ascii_whitespace()
                .all(|x| matches!(x, SCOPE | "offline_access"))
    })
}
impl Authorization {
    fn validate(&self, app: &App) -> ApiResult<()> {
        if self.client_id != CLIENT
            || self.redirect_uri != CALLBACK
            || self.response_type != "code"
            || self.state.is_empty()
            || self.state.len() > 4096
            || self.resource != format!("{}/mcp", app.origin)
            || !scope_ok(self.scope.as_deref())
            || self.code_challenge_method != "S256"
            || !URL_SAFE_NO_PAD
                .decode(&self.code_challenge)
                .is_ok_and(|v| v.len() == 32)
        {
            return Err(bad("Pedido de autorização inválido."));
        }
        Ok(())
    }
}
async fn authorize(
    State(app): State<Shared>,
    Query(auth): Query<Authorization>,
) -> ApiResult<Html<&'static str>> {
    auth.validate(&app)?;
    Ok(Html(include_str!("../../admin/index.html")))
}
#[derive(Deserialize)]
struct Decision {
    allow: bool,
}
async fn consent(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(auth): Query<Authorization>,
    Json(decision): Json<Decision>,
) -> ApiResult<Json<Value>> {
    auth.validate(&app)?;
    let session = app.session(&headers, true)?;
    let mut redirect = url::Url::parse(CALLBACK).unwrap();
    redirect
        .query_pairs_mut()
        .append_pair("iss", &app.origin)
        .append_pair("state", &auth.state);
    if !decision.allow {
        redirect
            .query_pairs_mut()
            .append_pair("error", "access_denied");
    } else {
        if now() - session.auth_at > 300 {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "Saia e entre novamente com sua passkey antes de conectar.".into(),
            ));
        }
        let id = Uuid::new_v4().simple().to_string();
        let code = token();
        let mut db = app.db.lock().unwrap();
        let tx = db.transaction().map_err(anyhow::Error::from)?;
        tx.execute("DELETE FROM api_keys WHERE id IN (SELECT key_id FROM dot_grants WHERE coalesce(refresh_until,code_until) <= ?1)",[now()]).map_err(anyhow::Error::from)?;
        tx.execute(
            "INSERT INTO api_keys VALUES(?1,'ChatGPT · Dot',?2,?3)",
            params![id, digest(&token()), now()],
        )
        .map_err(anyhow::Error::from)?;
        tx.execute(
            "INSERT INTO dot_grants(key_id,code_hash,challenge,code_until) VALUES(?1,?2,?3,?4)",
            params![id, digest(&code), auth.code_challenge, now() + 120],
        )
        .map_err(anyhow::Error::from)?;
        audit(&tx, "dot_authorized", &id)?;
        tx.commit().map_err(anyhow::Error::from)?;
        redirect.query_pairs_mut().append_pair("code", &code);
    }
    Ok(Json(json!({"redirect":redirect.as_str()})))
}

#[derive(Deserialize)]
struct Exchange {
    client_id: String,
    grant_type: String,
    resource: Option<String>,
    scope: Option<String>,
    redirect_uri: Option<String>,
    code: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}
async fn exchange(State(app): State<Shared>, Form(req): Form<Exchange>) -> ApiResult<Response> {
    if req.client_id != CLIENT {
        return Ok(error("invalid_client"));
    }
    if req
        .resource
        .as_ref()
        .is_some_and(|r| r != &format!("{}/mcp", app.origin))
        || !scope_ok(req.scope.as_deref())
    {
        return Ok(error("invalid_target"));
    }
    let mut db = app.db.lock().unwrap();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(anyhow::Error::from)?;
    let id:Option<String>=match req.grant_type.as_str(){
        "authorization_code"=>{
            let (Some(code),Some(verifier))=(req.code,req.code_verifier) else{return Ok(error("invalid_request"))};
            if req.redirect_uri.as_deref()!=Some(CALLBACK) || !(43..=128).contains(&verifier.len())
                || !verifier.bytes().all(|b|b.is_ascii_alphanumeric()||b"-._~".contains(&b)){return Ok(error("invalid_grant"))}
            let challenge=URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            tx.query_row("SELECT key_id FROM dot_grants WHERE code_hash=?1 AND challenge=?2 AND code_until>?3",
                params![digest(&code),challenge,now()],|r|r.get(0)).optional()
        }
        "refresh_token"=>{
            let Some(refresh)=req.refresh_token else{return Ok(error("invalid_request"))};
            tx.query_row("SELECT key_id FROM dot_grants WHERE refresh_hash=?1 AND refresh_until>?2",
                params![digest(&refresh),now()],|r|r.get(0)).optional()
        }
        _=>return Ok(error("unsupported_grant_type"))
    }.map_err(anyhow::Error::from)?;
    let Some(id) = id else {
        return Ok(error("invalid_grant"));
    };
    let access = format!("dot_{}", token());
    let refresh = token();
    tx.execute(
        "UPDATE api_keys SET token_hash=?1 WHERE id=?2",
        params![digest(&access), id],
    )
    .map_err(anyhow::Error::from)?;
    tx.execute("UPDATE dot_grants SET code_hash=NULL,challenge=NULL,code_until=NULL,access_until=?1,refresh_hash=?2,refresh_until=?3 WHERE key_id=?4",
        params![now()+3600,digest(&refresh),now()+30*86400,id]).map_err(anyhow::Error::from)?;
    tx.commit().map_err(anyhow::Error::from)?;
    Ok(Json(json!({"access_token":access,"token_type":"Bearer","expires_in":3600,"scope":SCOPE,"refresh_token":refresh})).into_response())
}
pub(super) fn authenticate(app: &App, headers: &HeaderMap) -> Result<Option<api::Key>> {
    if let Some(key) = api::authenticate(app, headers)? {
        return Ok(Some(key));
    }
    let mut values = headers.get_all("authorization").iter();
    let Some((scheme, raw)) = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
    else {
        return Ok(None);
    };
    if !scheme.eq_ignore_ascii_case("bearer") || !raw.starts_with("dot_") || values.next().is_some()
    {
        return Ok(None);
    }
    let hash = digest(raw);
    let db = app.db.lock().unwrap();
    let id=db.query_row("SELECT id FROM api_keys JOIN dot_grants ON key_id=id WHERE token_hash=?1 AND access_until>?2",
        params![hash,now()],|r|r.get(0)).optional()?;
    Ok(id.map(|id| api::Key { id, hash }))
}
