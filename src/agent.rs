//! Loop de tool use contra la Messages API de Claude (HTTP directo: no hay SDK oficial de Rust).
use crate::policy::{self, usd, Decision};
use crate::{freeticket, AppState, Proposal};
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

pub async fn chat(
    st: &mut AppState,
    http: &reqwest::Client,
    msg: String,
) -> Result<String, String> {
    let key =
        std::env::var("ANTHROPIC_API_KEY").map_err(|_| "Falta ANTHROPIC_API_KEY".to_string())?;
    st.history.push(json!({"role": "user", "content": msg}));
    // ponytail: tope fijo de pasos, sin compaction; alcanza para una demo.
    for _ in 0..10 {
        let res = http
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", &key)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "server-side-fallback-2026-07-01")
            .json(&json!({
                "model": MODEL, "max_tokens": 16000, "system": SYSTEM,
                "tools": tools(), "messages": st.history, "fallbacks": "default",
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
        st.history
            .push(json!({"role": "assistant", "content": content}));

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
                        run_tool(st, http, b["name"].as_str().unwrap_or(""), &b["input"]).await;
                    let (text, is_error) = match out {
                        Ok(t) => (t, false),
                        Err(e) => (e, true),
                    };
                    results.push(json!({"type": "tool_result", "tool_use_id": b["id"], "content": text, "is_error": is_error}));
                }
                st.history.push(json!({"role": "user", "content": results}));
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
    st: &mut AppState,
    http: &reqwest::Client,
    name: &str,
    input: &Value,
) -> Result<String, String> {
    let s = |k: &str| input[k].as_str().unwrap_or("").to_string();
    match name {
        "search_events" => Ok(freeticket::search(http, &s("q"), &s("city"))
            .await?
            .to_string()),
        "get_availability" => Ok(freeticket::availability(http, &s("slug"))
            .await?
            .to_string()),
        "get_wallet" => Ok(json!({
            "saldo_belo": usd(st.wallet.usdc_cents),
            "tasa_simulada_cop_por_usd": st.wallet.cop_per_usd,
            "presupuesto": usd(st.rules.budget_cents),
            "gastado": usd(st.spent_cents),
            "queda": usd(st.rules.budget_cents - st.spent_cents),
            "compra_sin_preguntar_hasta": usd(st.rules.auto_approve_max_cents),
            "max_entradas_por_compra": st.rules.max_tickets,
            "pausado": st.rules.paused,
            "pendientes": st.pending.len(),
        })
        .to_string()),
        "propose_purchase" => propose(st, http, input).await,
        _ => Err(format!("Herramienta desconocida: {name}")),
    }
}

async fn propose(
    st: &mut AppState,
    http: &reqwest::Client,
    input: &Value,
) -> Result<String, String> {
    let slug = input["slug"].as_str().ok_or("falta slug")?;
    let tt_id = input["ticket_type_id"]
        .as_str()
        .ok_or("falta ticket_type_id")?;
    let qty = input["quantity"].as_u64().ok_or("falta quantity")? as u32;
    let reason = input["reason"].as_str().unwrap_or("").to_string();

    // El precio sale de FreeTicket, nunca del modelo.
    let av = freeticket::availability(http, slug).await?;
    let (date, tt) = av["dates"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|d| {
            d["ticketTypes"]
                .as_array()?
                .iter()
                .find(|t| t["id"] == tt_id)
                .map(|t| (d, t))
        })
        .ok_or("Esa localidad no existe en este evento")?;
    if tt["soldOut"] == true || tt["available"].as_u64().unwrap_or(0) < qty as u64 {
        return Err("No hay cupo suficiente en esa localidad".into());
    }
    if qty as u64 > tt["maxPerOrder"].as_u64().unwrap_or(u64::MAX) {
        return Err(format!(
            "FreeTicket permite máximo {} por orden",
            tt["maxPerOrder"]
        ));
    }
    let unit = tt["buyerTotal"].as_i64().ok_or("Localidad sin precio")?;
    let total_cop = unit * qty as i64;
    let total_cents = st.wallet.cop_to_cents(total_cop);

    st.next_id += 1;
    let mut p = Proposal {
        id: st.next_id,
        event_name: freeticket::event_name(http, slug).await?,
        event_slug: slug.into(),
        starts_at: date["startsAt"].as_str().unwrap_or("").into(),
        ticket_type: tt["name"].as_str().unwrap_or("").into(),
        quantity: qty,
        total_cop,
        total_cents,
        reason,
        why_approval: String::new(),
    };

    match policy::evaluate(
        &st.rules,
        st.spent_cents,
        st.wallet.usdc_cents,
        total_cents,
        qty,
    ) {
        Decision::Auto => Ok(format!(
            "EJECUTADA. {}",
            execute(st, p, "automática, dentro de tus reglas")
        )),
        Decision::NeedsApproval(why) => {
            p.why_approval = why.clone();
            st.log(
                "pendiente",
                format!(
                    "Quiero comprar {} × {} para {} por {} ({}). Necesito tu aprobación: {why}",
                    qty,
                    p.ticket_type,
                    p.event_name,
                    cop(total_cop),
                    usd(total_cents)
                ),
            );
            st.pending.push(p);
            Ok(format!(
                "PENDIENTE de aprobación del usuario. Motivo: {why}"
            ))
        }
        Decision::Reject(why) => {
            st.log(
                "rechazada",
                format!(
                    "No compré {} × {} para {}: {why}",
                    qty, p.ticket_type, p.event_name
                ),
            );
            Ok(format!("RECHAZADA por las reglas del usuario: {why}"))
        }
    }
}

/// Mueve la plata y deja la explicación en la actividad.
pub fn execute(st: &mut AppState, p: Proposal, how: &str) -> String {
    let tx = match st.wallet.charge(p.total_cents, p.id) {
        Ok(tx) => tx,
        Err(e) => {
            let t = format!(
                "No pude pagar {} para {}: {e}.",
                usd(p.total_cents),
                p.event_name
            );
            st.log("error", t.clone());
            return t;
        }
    };
    st.spent_cents += p.total_cents;
    // ponytail: orden simulada; la real es POST /api/public/orders + pagar el checkoutUrl con la tarjeta Belo.
    let text = format!(
        "Compré {} × {} para {} ({}). Pagué {} = {} de tu saldo USDC en Belo (tasa simulada {} COP/USD). \
         Por qué: {}. Aprobación: {how}. Orden FT-SIM-{:04}, pago {tx}. Te quedan {} de presupuesto.",
        p.quantity, p.ticket_type, p.event_name, p.starts_at.replace('T', " ").get(..16).unwrap_or(""),
        cop(p.total_cop), usd(p.total_cents), st.wallet.cop_per_usd, p.reason, p.id,
        usd(st.rules.budget_cents - st.spent_cents),
    );
    st.log("compra", text.clone());
    text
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
