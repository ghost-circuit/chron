use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, query};
use crate::{
    db::Db,
    telegram::{self, Link, Pairing, Preferences, Settings},
};

pub(super) fn routes() -> Router<Db> {
    Router::new()
        .route("/api/telegram", get(settings).put(save).delete(disconnect))
        .route("/api/telegram/pair", post(pair))
        .route("/api/telegram/pair/check", post(check))
        .route("/api/telegram/pair/confirm", post(confirm))
        .layer(Extension(Arc::new(Pairing::default())))
}

async fn settings(State(db): State<Db>) -> Result<Json<Settings>, ApiError> {
    query(move || telegram::settings(&db)).await
}

async fn save(
    State(db): State<Db>,
    Json(prefs): Json<Preferences>,
) -> Result<Json<Value>, ApiError> {
    query(move || telegram::save(&db, prefs).map(|()| json!({}))).await
}

#[derive(Deserialize)]
struct Token {
    token: String,
}

#[derive(Deserialize)]
struct PairId {
    pair_id: String,
}

async fn pair(
    State(db): State<Db>,
    Extension(pairing): Extension<Arc<Pairing>>,
    Json(input): Json<Token>,
) -> Result<Json<Link>, ApiError> {
    query(move || pairing.start(&db, input.token)).await
}

async fn check(
    Extension(pairing): Extension<Arc<Pairing>>,
    Json(input): Json<PairId>,
) -> Result<Json<Value>, ApiError> {
    query(move || {
        pairing
            .check(&input.pair_id)
            .map(|chat| json!({ "chat": chat }))
    })
    .await
}

async fn confirm(
    State(db): State<Db>,
    Extension(pairing): Extension<Arc<Pairing>>,
    Json(input): Json<PairId>,
) -> Result<Json<Value>, ApiError> {
    query(move || pairing.confirm(&db, &input.pair_id).map(|()| json!({}))).await
}

async fn disconnect(
    State(db): State<Db>,
    Extension(pairing): Extension<Arc<Pairing>>,
) -> Result<Json<Value>, ApiError> {
    query(move || pairing.disconnect(&db).map(|()| json!({}))).await
}
