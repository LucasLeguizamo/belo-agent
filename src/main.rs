mod agent;
mod belo;
mod freeticket;
mod policy;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Serialize)]
pub struct AppState {
    pub rules: policy::Rules,
    pub wallet: belo::Wallet,
    pub spent_cents: i64,
    pub pending: Vec<Proposal>,
    pub log: Vec<LogEntry>,
    #[serde(skip)]
    pub history: Vec<Value>,
    #[serde(skip)]
    pub next_id: u64,
}

#[derive(Serialize, Clone)]
pub struct Proposal {
    pub id: u64,
    pub event_name: String,
    pub event_slug: String,
    pub starts_at: String,
    pub ticket_type: String,
    pub quantity: u32,
    pub total_cop: i64,
    pub total_cents: i64,
    pub reason: String,
    pub why_approval: String,
}

#[derive(Serialize)]
pub struct LogEntry {
    pub ts: u64,
    pub kind: String,
    pub text: String,
}

impl AppState {
    pub fn log(&mut self, kind: &str, text: String) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.log.push(LogEntry {
            ts,
            kind: kind.into(),
            text,
        });
    }
}

// ponytail: un solo Mutex global, en memoria; una conversación a la vez. Persistir/separar por usuario si sale de la demo.
#[derive(Clone)]
struct Ctx {
    st: Arc<Mutex<AppState>>,
    http: reqwest::Client,
}

type Res = Result<Json<Value>, (StatusCode, String)>;

fn snapshot(st: &AppState) -> Json<Value> {
    Json(serde_json::to_value(st).unwrap_or_default())
}

async fn state(State(c): State<Ctx>) -> Json<Value> {
    snapshot(&*c.st.lock().await)
}

async fn set_rules(State(c): State<Ctx>, Json(r): Json<policy::Rules>) -> Res {
    if r.budget_cents < 0 || r.auto_approve_max_cents < 0 {
        return Err((StatusCode::BAD_REQUEST, "Montos negativos".into()));
    }
    let mut st = c.st.lock().await;
    let t = format!(
        "Cambiaste las reglas: presupuesto {}, compra sola hasta {}, máximo {} entradas{}.",
        policy::usd(r.budget_cents),
        policy::usd(r.auto_approve_max_cents),
        r.max_tickets,
        if r.paused { ", agente PAUSADO" } else { "" }
    );
    st.rules = r;
    st.log("reglas", t);
    Ok(snapshot(&st))
}

#[derive(Deserialize)]
struct ChatIn {
    message: String,
}

async fn chat(State(c): State<Ctx>, Json(m): Json<ChatIn>) -> Res {
    let mut st = c.st.lock().await;
    let reply = agent::chat(&mut st, &c.http, m.message)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "reply": reply })))
}

async fn decide(State(c): State<Ctx>, Path((id, action)): Path<(u64, String)>) -> Res {
    let mut st = c.st.lock().await;
    let i = st
        .pending
        .iter()
        .position(|p| p.id == id)
        .ok_or((StatusCode::NOT_FOUND, "No existe esa propuesta".into()))?;
    let p = st.pending.remove(i);
    let note = if action == "approve" {
        agent::execute(&mut st, p, "la aprobaste vos")
    } else {
        let t = format!(
            "Rechazaste la compra de {} × {} para {}. No se movió plata.",
            p.quantity, p.ticket_type, p.event_name
        );
        st.log("rechazada", t.clone());
        t
    };
    // El agente se entera en la próxima vuelta del chat.
    st.history
        .push(json!({"role": "user", "content": format!("[Panel] {note}")}));
    Ok(snapshot(&st))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cop_per_usd = std::env::var("COP_PER_USD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4_000);
    let st = AppState {
        rules: policy::Rules {
            budget_cents: 10_000,
            auto_approve_max_cents: 3_000,
            max_tickets: 4,
            paused: false,
        },
        wallet: belo::Wallet {
            usdc_cents: 15_000,
            cop_per_usd,
        },
        spent_cents: 0,
        pending: vec![],
        log: vec![],
        history: vec![],
        next_id: 0,
    };
    let ctx = Ctx {
        st: Arc::new(Mutex::new(st)),
        http: reqwest::Client::new(),
    };

    let app = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../static/index.html")) }),
        )
        .route("/api/state", get(state))
        .route("/api/rules", post(set_rules))
        .route("/api/chat", post(chat))
        .route("/api/proposals/{id}/{action}", post(decide))
        .with_state(ctx);

    let port = std::env::var("PORT").unwrap_or_else(|_| "8787".into());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    println!("belo-agent en http://localhost:{port}");
    axum::serve(listener, app).await?;
    Ok(())
}
