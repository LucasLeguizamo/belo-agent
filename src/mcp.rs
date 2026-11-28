//! Endpoint MCP (Streamable HTTP, sin estado, solo JSON). Un agente externo solo puede proponer y consultar:
//! aprobar, rechazar, confirmar, editar reglas y pausar son del humano, en el panel.
use crate::{bearer, ct_eq, engine, http, Ctx};
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Este servidor aplica las reglas de gasto del usuario. Solo podés PROPONER compras de entradas y consultar; \
las aprueba una persona (o las reglas, si son chicas) y el monto lo vuelve a leer el servidor del vendedor: nunca confíes en un precio tuyo. \
Orden sugerido: ver_reglas, buscar_eventos, ver_disponibilidad, proponer_compra, estado_compra. \
/ This server enforces the user's spending rules. You can only PROPOSE ticket purchases and query; \
a human approves, and the amount is re-read from the merchant, so never rely on a price of your own. \
Suggested flow: ver_reglas, buscar_eventos, ver_disponibilidad, proponer_compra, estado_compra.";

/// `AGENT_TOKENS="Grok:tok1,Claude Desktop:tok2"` → [(nombre, token)]. Los vacíos se ignoran.
pub fn parse_tokens(s: &str) -> Vec<(String, String)> {
    s.split(',')
        .filter_map(|p| p.split_once(':'))
        .map(|(n, t)| (n.trim().to_string(), t.trim().to_string()))
        .filter(|(n, t)| !n.is_empty() && !t.is_empty())
        .collect()
}

fn tools() -> Value {
    json!([
        {"name": "ver_reglas",
         "description": "Muestra las reglas de gasto del usuario: presupuesto, cuánto lleva gastado, hasta cuánto se compra sin preguntar, máximo de entradas y si el agente está pausado. Llamala antes de proponer. / Shows the user's spending rules and what is left.",
         "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}},
        {"name": "buscar_eventos",
         "description": "Busca eventos a la venta en FreeTicket (Colombia, precios en COP). Devuelve slug, nombre, ciudad, próxima fecha y precio desde. / Searches events for sale.",
         "inputSchema": {"type": "object", "properties": {
            "q": {"type": "string", "description": "Nombre del evento o artista / event or artist name"},
            "city": {"type": "string", "description": "Ciudad / city"}}, "additionalProperties": false}},
        {"name": "ver_disponibilidad",
         "description": "Localidades de un evento: id, nombre, buyerTotal (precio final por unidad en COP), cupo y máximo por orden. El ticket_type_id sale de acá. / Ticket types and prices of one event.",
         "inputSchema": {"type": "object", "properties": {
            "slug": {"type": "string", "description": "El slug que devolvió buscar_eventos"}},
            "required": ["slug"], "additionalProperties": false}},
        {"name": "proponer_compra",
         "description": "Propone comprar entradas. NO compra directamente: el servidor lee el precio real, aplica las reglas del usuario y responde si quedó pendiente de aprobación humana, en espera de confirmación en belo o rechazada. Contá el resultado tal cual. Guardá el número de propuesta y consultalo con estado_compra. / Proposes a purchase; it is only a proposal.",
         "inputSchema": {"type": "object", "properties": {
            "slug": {"type": "string"},
            "ticket_type_id": {"type": "string", "description": "id de la localidad, de ver_disponibilidad"},
            "qty": {"type": "integer", "minimum": 1, "description": "Cantidad de entradas"},
            "reason": {"type": "string", "description": "Por qué esta compra, en una frase simple para el usuario"}},
            "required": ["slug", "ticket_type_id", "qty", "reason"], "additionalProperties": false}},
        {"name": "estado_compra",
         "description": "Estado de una propuesta: pending_human, awaiting_belo, executed, rejected o expired, con la nota final. / Status of a proposal.",
         "inputSchema": {"type": "object", "properties": {
            "id": {"type": "integer", "description": "Número de propuesta que devolvió proponer_compra"}},
            "required": ["id"], "additionalProperties": false}}
    ])
}

fn rpc_error(id: &Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

/// Nombre del agente si el bearer coincide con algún token configurado (recorre todos, sin cortar antes).
pub fn authenticate(c: &Ctx, headers: &HeaderMap) -> Option<String> {
    let given = bearer(headers).filter(|t| !t.is_empty())?;
    let mut found = None;
    for (name, tok) in c.agents.iter() {
        if ct_eq(tok, given) {
            found = Some(name.clone());
        }
    }
    found
}

async fn call_tool(c: &Ctx, agent: &str, name: &str, a: &Value) -> Result<String, String> {
    let s = |k: &str| a[k].as_str().unwrap_or("").trim().to_string();
    let slug = || {
        let v = s("slug");
        if crate::engine::is_slug(&v) {
            Ok(v)
        } else {
            Err("slug inválido".to_string())
        }
    };
    match name {
        "ver_reglas" => Ok(engine::rules(&c.store).await?.to_string()),
        "buscar_eventos" => Ok(engine::search_events(http(), &s("q"), &s("city"))
            .await?
            .to_string()),
        "ver_disponibilidad" => Ok(engine::availability(http(), &slug()?).await?.to_string()),
        "proponer_compra" => {
            let (tt, reason) = (s("ticket_type_id"), s("reason"));
            if tt.is_empty() || reason.is_empty() {
                return Err("Faltan ticket_type_id o reason".into());
            }
            let reason: String = reason.chars().take(300).collect();
            let r =
                engine::propose(&c.store, http(), agent, &slug()?, &tt, &a["qty"], &reason).await?;
            Ok(json!({ "resultado": r }).to_string())
        }
        "estado_compra" => {
            let id = a["id"].as_u64().ok_or("id tiene que ser un entero")?;
            Ok(engine::status(&c.store, id).await?.to_string())
        }
        _ => Err(format!("Herramienta desconocida: {name}")),
    }
}

pub async fn handle(State(c): State<Ctx>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(agent) = authenticate(&c, &headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(rpc_error(
                &Value::Null,
                -32001,
                "Falta o es inválido el token: Authorization: Bearer <token>",
            )),
        )
            .into_response();
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return reply(
                StatusCode::BAD_REQUEST,
                rpc_error(&Value::Null, -32700, "JSON inválido"),
            )
        }
    };
    if !msg.is_object() {
        return reply(
            StatusCode::BAD_REQUEST,
            rpc_error(&Value::Null, -32600, "Un mensaje por request (sin batch)"),
        );
    }
    let Some(id) = msg.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response(); // notificaciones (initialized, cancelled…)
    };
    let p = &msg["params"];
    let touches_state = matches!(
        p["name"].as_str(),
        Some("ver_reglas" | "proponer_compra" | "estado_compra")
    );
    if msg["method"] == "tools/call" && touches_state && !c.money_ready() {
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            rpc_error(&id, -32002, crate::NO_STORE),
        );
    }
    let result = match msg["method"].as_str().unwrap_or("") {
        "initialize" => {
            let want = p["protocolVersion"].as_str().unwrap_or("");
            json!({
                "protocolVersion": VERSIONS.iter().find(|v| **v == want).unwrap_or(&VERSIONS[0]),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "belo-agent", "version": env!("CARGO_PKG_VERSION")},
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = p["name"].as_str().unwrap_or("");
            let (text, is_error) = match call_tool(&c, &agent, name, &p["arguments"]).await {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        m => {
            return reply(
                StatusCode::OK,
                rpc_error(&id, -32601, &format!("Método desconocido: {m}")),
            )
        }
    };
    reply(
        StatusCode::OK,
        json!({"jsonrpc": "2.0", "id": id, "result": result}),
    )
}

fn reply(code: StatusCode, v: Value) -> Response {
    (code, Json(v)).into_response()
}
