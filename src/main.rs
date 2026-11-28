mod agent;
mod belo;
mod engine;
mod freeticket;
mod policy;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use engine::AppState;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Mutex;

// ponytail: un solo Mutex global, en memoria; una conversación a la vez. Persistir/separar por usuario si sale de la demo.
#[derive(Clone)]
struct Ctx {
    st: Arc<Mutex<AppState>>,
    http: reqwest::Client,
}

type Res = Result<Json<Value>, (StatusCode, String)>;

fn snapshot(st: &AppState) -> Json<Value> {
    let mut v = serde_json::to_value(st).unwrap_or_default();
    v["wallet"] = json!(belo::WalletView {
        usdc_cents: st.wallet.balance(),
        cop_per_usd: st.cop_per_usd,
        sim: st.wallet.is_sim(),
    });
    Json(v)
}

async fn state(State(c): State<Ctx>) -> Json<Value> {
    let mut st = c.st.lock().await;
    st.sweep();
    snapshot(&st)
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
    st.log("reglas", "Panel", t);
    Ok(snapshot(&st))
}

#[derive(Deserialize)]
struct ChatIn {
    message: String,
}

async fn chat(State(c): State<Ctx>, Json(m): Json<ChatIn>) -> Res {
    let reply = agent::chat(&c.st, &c.http, m.message)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "reply": reply })))
}

async fn decide(State(c): State<Ctx>, Path((id, action)): Path<(u64, String)>) -> Res {
    let mut st = c.st.lock().await;
    let note = match action.as_str() {
        "approve" => st.approve(id),
        "reject" => st.reject(id),
        "confirm" => st.confirm(id),
        _ => return Err((StatusCode::BAD_REQUEST, "Acción desconocida".into())),
    }
    .map_err(|e| (StatusCode::CONFLICT, e))?;
    // El agente del panel se entera en la próxima vuelta del chat.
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
    let wallet: Box<dyn belo::Wallet> = match std::env::var("BELO_MODE").as_deref() {
        Ok("sim") | Err(_) => Box::new(belo::SimWallet::new(15_000)),
        Ok("real") => {
            anyhow::bail!("BELO_MODE=real todavía no está implementado: usá BELO_MODE=sim")
        }
        Ok(m) => anyhow::bail!("BELO_MODE desconocido: {m} (sim|real)"),
    };
    // Fijo por config: nunca sale del modelo ni de un agente externo.
    let destination =
        std::env::var("BELO_DESTINATION").unwrap_or_else(|_| "sim-caja-freeticket".into());
    let st = AppState::new(
        policy::Rules {
            budget_cents: 10_000,
            auto_approve_max_cents: 3_000,
            max_tickets: 4,
            paused: false,
        },
        wallet,
        cop_per_usd,
        destination,
    );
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
