//! Loop de tool use contra la Messages API de Claude (HTTP directo: no hay SDK oficial de Rust).
use crate::engine::{self, Status, PANEL_AGENT};
use crate::policy::usd;
use crate::Ctx;
use serde_json::{json, Value};

const MODEL: &str = "claude-opus-5-5";

const SYSTEM: &str = "Sos el agente de compras de una persona que guarda su plata en Belo (saldo en USDC). \
Podés buscar y comprar entradas de eventos en FreeTicket (Colombia, precios en COP). \
Reglas de trabajo: \
1) Antes de proponer una compra, llamá get_wallet y get_availability. Nunca inventes precios ni ids. \
2) Toda compra pasa por propose_purchase: el sistema aplica las reglas del usuario y decide si se ejecuta, queda pendiente de aprobación o se rechaza. Contá el resultado tal como vino. \
3) Si queda pendiente, decile que la apruebe o rechace en el panel. \
4) Explicá en español simple y corto qué hiciste, por qué y cuánta plata se movió (COP y USD).";

fn tools() -> Value {
    json!([
        {"name": "search_events",
         "description": "Busca eventos a la venta en FreeTicket. Devuelve slug, nombre, ciudad, próxima fecha y precio final desde (COP).",
         "input_schema": {"type": "object", "properties": {
            "q": {"type": "string", "description": "Nombre del evento o artista"},
            "city": {"type": "string"}}, "additionalProperties": false}},
        {"name": "get_availability",
         "description": "Localidades de un evento: id, nombre, buyerTotal (precio final por unidad en COP), cupo y máximo por orden.",
         "input_schema": {"type": "object", "properties": {"slug": {"type": "string"}},
            "required": ["slug"], "additionalProperties": false}},
        {"name": "get_wallet",
         "description": "Saldo en Belo, reglas que puso el usuario y cuánto presupuesto le queda.",
         "input_schema": {"type": "object", "properties": {}, "additionalProperties": false}},
        {"name": "propose_purchase",
         "description": "Propone comprar entradas. El sistema calcula el precio real y aplica las reglas: ejecuta, deja pendiente de aprobación o rechaza. Leé el resultado antes de decir que se compró.",
         "input_schema": {"type": "object", "properties": {
            "slug": {"type": "string"},
            "ticket_type_id": {"type": "string"},
            "quantity": {"type": "integer", "minimum": 1},
            "reason": {"type": "string", "description": "Por qué esta compra, en una frase simple para el usuario"}},
            "required": ["slug", "ticket_type_id", "quantity", "reason"], "additionalProperties": false}}
    ])
}

/// Una sesión de chat = un `sid` que manda el panel; así dos chats a la vez no se mezclan.
/// No se retiene el estado durante las llamadas a Claude ni a FreeTicket: el panel sigue respondiendo.
pub async fn chat(c: &Ctx, sid: &str, msg: String) -> Result<String, String> {
    let (st, http) = (&*c.store, crate::http());
    let key =
        std::env::var("ANTHROPIC_API_KEY").map_err(|_| "Falta ANTHROPIC_API_KEY".to_string())?;
    let mut history = st.hist(sid).await?;
    history.push(json!({"role": "user", "content": msg}));
    let out = run(c, http, &key, &mut history).await;
    st.put_hist(sid, &history).await?;
    out
}

async fn run(
    c: &Ctx,
    http: &reqwest::Client,
    key: &str,
    history: &mut Vec<Value>,
) -> Result<String, String> {
    // ponytail: tope fijo de pasos, sin compaction; alcanza para una demo.
    for _ in 0..10 {
        let res = http
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "server-side-fallback-2026-07-01")
            .json(&json!({
                "model": MODEL, "max_tokens": 16000, "system": SYSTEM,
                "tools": tools(), "messages": history, "fallbacks": "default",
            }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let body: Value = res.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("Claude {status}: {}", body["error"]["message"]));
        }
        let content = body["content"].clone();
        // El contenido va completo de vuelta (thinking y fallback incluidos), sin tocarlo.
        history.push(json!({"role": "assistant", "content": content}));

        match body["stop_reason"].as_str() {
            Some("tool_use") => {
                let mut results = vec![];
                for b in content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "tool_use")
                {
                    let out =
                        run_tool(c, http, b["name"].as_str().unwrap_or(""), &b["input"]).await;
                    let (text, is_error) = match out {
                        Ok(t) => (t, false),
                        Err(e) => (e, true),
                    };
                    results.push(json!({"type": "tool_result", "tool_use_id": b["id"], "content": text, "is_error": is_error}));
                }
                history.push(json!({"role": "user", "content": results}));
            }
            Some("refusal") => return Ok("No puedo ayudar con ese pedido.".into()),
            _ => {
                let text: Vec<&str> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "text")
                    .filter_map(|b| b["text"].as_str())
                    .collect();
                return Ok(text.join("\n"));
            }
        }
    }
    Ok("Me detuve: la tarea llevó demasiados pasos.".into())
}

async fn run_tool(
    c: &Ctx,
    http: &reqwest::Client,
    name: &str,
    input: &Value,
) -> Result<String, String> {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    match name {
        "search_events" => Ok(engine::search_events(http, &s("q"), &s("city"))
            .await?
            .to_string()),
        "get_availability" => Ok(engine::availability(http, &s("slug")).await?.to_string()),
        "get_wallet" => {
            engine::refresh(c).await;
            let bal = c.wallet.balance(&c.store).await;
            let saldo = match &bal {
                Ok(b) => usd(*b),
                Err(e) => format!("no disponible: {e}"),
            };
            c.store
                .with(|st| {
                    st.sweep();
                    let n = |x: Status| st.proposals.iter().filter(|p| p.status == x).count();
                    json!({
                    "saldo_belo": saldo,
                    "tasa_cop_por_usd": st.cop_per_usd,
                    "presupuesto": usd(st.rules.budget_cents),
                    "gastado": usd(st.spent_cents),
                    "queda": usd(st.rules.budget_cents - st.spent_cents),
                    "compra_sin_preguntar_hasta": usd(st.rules.auto_approve_max_cents),
                    "max_entradas_por_compra": st.rules.max_tickets,
                    "pausado": st.rules.paused,
                    "pendientes_de_aprobacion": n(Status::PendingHuman),
                    "esperando_confirmacion_en_belo": n(Status::AwaitingBelo) + n(Status::Quoting),
                    "a_revisar": n(Status::Review),
                })
                .to_string()
                })
                .await
        }
        "propose_purchase" => {
            engine::propose(
                c,
                PANEL_AGENT,
                &s("slug"),
                &s("ticket_type_id"),
                &input["quantity"],
                &s("reason"),
            )
            .await
        }
        _ => Err(format!("Herramienta desconocida: {name}")),
    }
}

pub fn cop(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    format!("{}{out} COP", if n < 0 { "-" } else { "" })
}

#[cfg(test)]
mod tests {
    #[test]
    fn cop_format() {
        assert_eq!(super::cop(100_710), "100.710 COP");
        assert_eq!(super::cop(950), "950 COP");
        assert_eq!(super::cop(1_000_000), "1.000.000 COP");
    }
}
