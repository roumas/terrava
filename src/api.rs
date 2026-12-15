//! API HTTP des services centraux (équivalent de « Robust » dans OpenSim) :
//! comptes, cadastre, boutiques et messages.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(|| async { "Terrava : services centraux\n" }))
        .route("/time", get(time))
        .route("/accounts", post(create_account))
        .route("/accounts/{id}", get(get_account))
        .route("/login", post(login))
        .route("/parcels", get(list_parcels))
        .route("/parcels/{id}", get(get_parcel))
        .route("/parcels/{id}/claim", post(claim_parcel))
        .route("/parcels/{id}/shop", post(set_shop))
        .route("/parcels/{id}/messages", post(post_message))
        .with_state(state)
}

/// Erreur d'API : un message en français et un code HTTP.
pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::BAD_REQUEST, e.to_string())
    }
}

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("{what} introuvable"))
}

type ApiResult<T> = Result<Json<T>, ApiError>;

async fn time(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(json!({ "game_time": s.clock.now(), "accel": s.clock.accel() }))
}

#[derive(Deserialize)]
struct NewAccount {
    name: String,
}

async fn create_account(
    State(s): State<AppState>,
    Json(body): Json<NewAccount>,
) -> ApiResult<crate::protocol::Account> {
    Ok(Json(s.db.create_account(&body.name)?))
}

/// Connexion par nom (prototype, sans mot de passe) : retrouve le compte ou
/// le crée.
async fn login(
    State(s): State<AppState>,
    Json(body): Json<NewAccount>,
) -> ApiResult<crate::protocol::Account> {
    Ok(Json(s.db.login(&body.name)?))
}

async fn get_account(
    State(s): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<crate::protocol::Account> {
    s.db.account(id)?
        .map(Json)
        .ok_or_else(|| not_found("compte"))
}

async fn list_parcels(State(s): State<AppState>) -> ApiResult<Vec<crate::protocol::Parcel>> {
    Ok(Json(s.db.parcels()?))
}

async fn get_parcel(
    State(s): State<AppState>,
    Path(id): Path<i64>,
) -> ApiResult<crate::protocol::ParcelView> {
    s.db.parcel_view(id, s.clock.now())?
        .map(Json)
        .ok_or_else(|| not_found("parcelle"))
}

#[derive(Deserialize)]
struct Claim {
    account_id: i64,
}

async fn claim_parcel(
    State(s): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<Claim>,
) -> ApiResult<crate::protocol::Parcel> {
    Ok(Json(s.db.claim_parcel(id, body.account_id)?))
}

#[derive(Deserialize)]
struct NewShop {
    account_id: i64,
    item: String,
    price: i64,
    stock: i64,
    rate_per_hour: f64,
}

async fn set_shop(
    State(s): State<AppState>,
    Path(id): Path<i64>,
    Json(b): Json<NewShop>,
) -> ApiResult<crate::protocol::Shop> {
    Ok(Json(s.db.set_shop(
        id,
        b.account_id,
        &b.item,
        b.price,
        b.stock,
        b.rate_per_hour,
        s.clock.now(),
    )?))
}

#[derive(Deserialize)]
struct NewMessage {
    account_id: i64,
    text: String,
}

async fn post_message(
    State(s): State<AppState>,
    Path(id): Path<i64>,
    Json(b): Json<NewMessage>,
) -> ApiResult<crate::protocol::Message> {
    let author =
        s.db.account(b.account_id)?
            .ok_or_else(|| not_found("compte"))?;
    Ok(Json(s.db.post_message(
        id,
        &author.name,
        &b.text,
        s.clock.now(),
    )?))
}
