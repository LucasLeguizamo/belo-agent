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
Para finanzas: ver_guia {tema: perfil-cliente}, ver_finanzas, y después presupuesto-freelance y plan-ahorro-belo (ver_guia). \
Las cuentas las hace el servidor, no las rehagas: ver_cobros (cobros por mes y regularidad), calcular_presupuesto (reparto) y simular_meta (aporte o meses para una meta); solo lectura y estimadas. \
Para pasar pesos (ARS) a dólares digitales (USDC/USDT) o al revés: cotizar_conversion {de, a, monto} solo cotiza; proponer_conversion {de, a, monto, reason} deja la propuesta SIEMPRE pendiente de la persona (la aprueba en el panel y después en la app de belo) y se sigue con estado_compra. \
Para salidas: ver_reglas, buscar_eventos, ver_disponibilidad, proponer_compra, estado_compra. \
/ This server enforces the user's spending rules. You can only PROPOSE ticket purchases and query; \
a human approves, and the amount is re-read from the merchant, so never rely on a price of your own. \
Suggested flow: ver_reglas, buscar_eventos, ver_disponibilidad, proponer_compra, estado_compra. \
Finance maths (ver_cobros, calcular_presupuesto, simular_meta) is done by the server, read-only and estimated: do not redo it. \
ARS to USDC/USDT (or back): cotizar_conversion only quotes; proponer_conversion always waits for a human (panel, then the belo app); follow it with estado_compra.";

/// Las skills, servidas a agentes que no leen archivos (Grok, Instinct): una sola fuente, `.claude/skills`.
pub const GUIAS: [(&str, &str); 4] = [
    (
        "perfil-cliente",
        include_str!("../.claude/skills/perfil-cliente/SKILL.md"),
    ),
    (
        "presupuesto-freelance",
        include_str!("../.claude/skills/presupuesto-freelance/SKILL.md"),
    ),
    (
        "plan-ahorro-belo",
        include_str!("../.claude/skills/plan-ahorro-belo/SKILL.md"),
    ),
    (
        "salidas-freeticket",
        include_str!("../.claude/skills/salidas-freeticket/SKILL.md"),
    ),
];

pub fn guia(tema: &str) -> Option<&'static str> {
    GUIAS.iter().find(|(n, _)| *n == tema).map(|(_, t)| *t)
}

/// `AGENT_TOKENS="Grok:tok1,Claude Desktop:tok2"` → [(nombre, token)]. Los vacíos se ignoran.
pub fn parse_tokens(s: &str) -> Vec<(String, String)> {
    s.split(',')
        .filter_map(|p| p.split_once(':'))
        .map(|(n, t)| (n.trim().to_string(), t.trim().to_string()))
        .filter(|(n, t)| !n.is_empty() && !t.is_empty())
        .collect()
}

pub const MIN_TOKEN_LEN: usize = 24;

/// Reglas de los tokens: largos, únicos, ninguno igual al de admin y sin nombres reservados.
/// Los mensajes nunca incluyen el token.
pub fn validate_tokens(admin: Option<&str>, agents: &[(String, String)]) -> Result<(), String> {
    let short = |t: &str| t.chars().count() < MIN_TOKEN_LEN;
    if admin.is_some_and(short) {
        return Err(format!(
            "ADMIN_TOKEN tiene que tener al menos {MIN_TOKEN_LEN} caracteres"
        ));
    }
    for (i, (name, tok)) in agents.iter().enumerate() {
        if short(tok) {
            return Err(format!(
                "El token del agente \"{name}\" tiene que tener al menos {MIN_TOKEN_LEN} caracteres"
            ));
        }
        if [crate::engine::PANEL_AGENT, "Panel"].contains(&name.as_str()) {
            return Err(format!(
                "\"{name}\" es un nombre reservado: usá otro en AGENT_TOKENS"
            ));
        }
        if admin.is_some_and(|a| ct_eq(a, tok)) {
            return Err(format!(
                "El token del agente \"{name}\" es igual a ADMIN_TOKEN"
            ));
        }
        for (n2, t2) in &agents[..i] {
            if n2 == name {
                return Err(format!(
                    "Nombre de agente repetido en AGENT_TOKENS: \"{name}\""
                ));
            }
            if ct_eq(t2, tok) {
                return Err(format!("\"{n2}\" y \"{name}\" comparten el mismo token"));
            }
        }
    }
    Ok(())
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
        {"name": "ver_finanzas",
         "description": "Solo lectura. Foto de la cuenta de belo del usuario: saldos por moneda con rendimiento anual y lo ganado, alcancías, y lo cobrado en 30 y 90 días. Base para perfilar y armar presupuesto o plan de ahorro. No mueve plata. / Read-only snapshot of the user's belo account.",
         "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}},
        {"name": "ver_cobros",
         "description": "Solo lectura. Lo cobrado por bloques de 30 días hacia atrás (hasta 6), en la moneda de cobros, con promedio y regularidad (estable, irregular o sin_historial). Las cuentas las hace el servidor en centavos: no las rehagas. No mueve plata. / Read-only income per 30-day block, with average and regularity.",
         "inputSchema": {"type": "object", "properties": {
            "meses": {"type": "integer", "minimum": 1, "maximum": 6, "description": "Cantidad de bloques de 30 días, default 3 / number of 30-day blocks"}},
            "additionalProperties": false}},
        {"name": "calcular_presupuesto",
         "description": "Solo lectura. Reparte lo cobrado: base prudente = el menor entre lo cobrado en 30 días y el promedio de 3 meses. Devuelve impuestos, fijos, emergencia, ahorro y entretenimiento como strings decimales redondeados para abajo, lo que sobra, y una alerta si los fijos más los impuestos no entran (entretenimiento sugerido 0). Solo sugiere: el % de entretenimiento lo guarda la persona en el panel. / Read-only budget split computed by the server; it never changes rules.",
         "inputSchema": {"type": "object", "properties": {
            "fijos": {"type": "string", "description": "Gastos fijos mensuales, string decimal, ej. \"600.00\" / monthly fixed costs"},
            "impuestos_pct": {"type": "integer", "minimum": 0, "maximum": 60, "description": "% de la base para impuestos / tax %"},
            "emergencia_pct": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Default 15"},
            "ahorro_pct": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Default 10"},
            "entretenimiento_pct": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Default 5"}},
            "required": ["fijos", "impuestos_pct"], "additionalProperties": false}},
        {"name": "simular_meta",
         "description": "Solo lectura, todo estimado. Para una meta de ahorro devuelve el aporte mensual necesario (si pasás meses) o los meses necesarios (si pasás aporte_mensual), con el interés estimado según la tasa anual de rendimiento que informa belo; sin tasa, interés null. Pasá meses o aporte_mensual, uno solo. / Read-only savings-goal estimate: monthly contribution or months needed, with estimated interest.",
         "inputSchema": {"type": "object", "properties": {
            "monto_meta": {"type": "string", "description": "Monto a juntar, string decimal / target amount"},
            "ya_tengo": {"type": "string", "description": "Lo ya ahorrado, string decimal, default \"0.00\" / already saved"},
            "meses": {"type": "integer", "minimum": 1, "maximum": 120, "description": "Plazo / months"},
            "aporte_mensual": {"type": "string", "description": "Aporte por mes, string decimal / monthly contribution"}},
            "required": ["monto_meta"], "additionalProperties": false}},
        {"name": "cotizar_conversion",
         "description": "Solo lectura. Cotiza pasar pesos (ARS) a dólares digitales (USDC o USDT) o al revés, sin mover plata: devuelve cuánto sale, cuánto recibe, tasa, comisión, vencimiento y debits. `monto` es lo que SALE, en la moneda `de`, string decimal. Para convertir de verdad usá proponer_conversion. / Read-only quote for ARS to USDC/USDT or back; nothing moves. `monto` is what you pay, in currency `de`.",
         "inputSchema": {"type": "object", "properties": {
            "de": {"type": "string", "enum": ["ARS", "USDC", "USDT"], "description": "Moneda que sale / currency you pay"},
            "a": {"type": "string", "enum": ["ARS", "USDC", "USDT"], "description": "Moneda que recibís / currency you get"},
            "monto": {"type": "string", "description": "Monto en la moneda de, string decimal, ej. \"50000.00\" / amount in `de`"}},
            "required": ["de", "a", "monto"], "additionalProperties": false}},
        {"name": "proponer_conversion",
         "description": "Propone pasar pesos (ARS) a USDC/USDT o al revés. NO convierte: queda SIEMPRE pendiente de que la persona la apruebe en el panel (aunque sea chica; si el agente está pausado, se rechaza) y después la confirma en la app de belo. Al aprobar, el servidor cotiza de nuevo y, si lo que recibís empeora más de 1 %, pide aprobar otra vez. No gasta el presupuesto de entretenimiento. Guardá el número de propuesta y consultalo con estado_compra. / Proposes a currency conversion; a human always approves it.",
         "inputSchema": {"type": "object", "properties": {
            "de": {"type": "string", "enum": ["ARS", "USDC", "USDT"]},
            "a": {"type": "string", "enum": ["ARS", "USDC", "USDT"]},
            "monto": {"type": "string", "description": "Monto en la moneda de, string decimal / amount in `de`"},
            "reason": {"type": "string", "description": "Por qué, en una frase simple para el usuario"}},
            "required": ["de", "a", "monto", "reason"], "additionalProperties": false}},
        {"name": "ver_guia",
         "description": "Devuelve la guía (skill) a seguir: perfil-cliente (perfilar al usuario), presupuesto-freelance (repartir lo cobrado), plan-ahorro-belo (plan de ahorro e inversión dentro de belo), salidas-freeticket (comprar entradas). Leela antes de aconsejar. / Returns the playbook for a task.",
         "inputSchema": {"type": "object", "properties": {
            "tema": {"type": "string", "enum": ["perfil-cliente", "presupuesto-freelance", "plan-ahorro-belo", "salidas-freeticket"]}},
            "required": ["tema"], "additionalProperties": false}},
        {"name": "estado_compra",
         "description": "Estado de una propuesta (compra de entradas o conversión; las conversiones traen tipo, de, a, sale, recibe_aprox y tasa): pending_human, quoting, awaiting_belo, executed, rejected, expired o review (no se sabe si belo cobró: la persona revisa), con la nota final. / Status of a proposal.",
         "inputSchema": {"type": "object", "properties": {
            "id": {"type": "integer", "description": "Número de propuesta que devolvió proponer_compra o proponer_conversion"}},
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
        "ver_reglas" => Ok(engine::rules(c).await?.to_string()),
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
            let r = engine::propose(c, agent, &slug()?, &tt, &a["qty"], &reason).await?;
            Ok(json!({ "resultado": r }).to_string())
        }
        "cotizar_conversion" => Ok(engine::quote_swap(c, a).await?.to_string()),
        "proponer_conversion" => {
            let reason: String = s("reason").chars().take(300).collect();
            if reason.is_empty() {
                return Err("Falta reason".into());
            }
            let r = engine::propose_swap(c, agent, a, &reason).await?;
            Ok(json!({ "resultado": r }).to_string())
        }
        "ver_finanzas" => Ok(engine::finances(c).await?.to_string()),
        "ver_cobros" => Ok(engine::collections(c, a).await?.to_string()),
        "calcular_presupuesto" => Ok(engine::budget(c, a).await?.to_string()),
        "simular_meta" => Ok(engine::goal(c, a).await?.to_string()),
        "ver_guia" => guia(&s("tema"))
            .map(Into::into)
            .ok_or_else(|| "tema desconocido: perfil-cliente, presupuesto-freelance, plan-ahorro-belo o salidas-freeticket".into()),
        "estado_compra" => {
            let id = a["id"].as_u64().ok_or("id tiene que ser un entero")?;
            Ok(engine::status(c, id, agent).await?.to_string())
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
    if !c
        .store
        .rate_ok(&agent, crate::AGENT_RPM)
        .await
        .unwrap_or(true)
    {
        return crate::too_many(&agent);
    }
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
        Some(
            "ver_reglas"
                | "ver_finanzas"
                | "proponer_compra"
                | "estado_compra"
                | "cotizar_conversion"
                | "proponer_conversion"
        )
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
