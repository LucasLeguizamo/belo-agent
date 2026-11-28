//! Catálogo real de FreeTicket (API pública, solo lectura) y emisión de la entrada pagada con belo (API B2B).
use serde_json::{json, Value};

fn base() -> String {
    std::env::var("FREETICKET_API")
        .unwrap_or_else(|_| "https://appfreeticket.com/api/public".into())
}

async fn get(http: &reqwest::Client, path: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let res = http
        .get(format!("{}{path}", base()))
        .query(query)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    let body: Value = res.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("FreeTicket {status}: {}", body["error"]));
    }
    Ok(body["data"].clone())
}

pub async fn search(http: &reqwest::Client, q: &str, city: &str) -> Result<Value, String> {
    let mut query = vec![("pageSize", "10")];
    if !q.is_empty() {
        query.push(("q", q));
    }
    if !city.is_empty() {
        query.push(("city", city));
    }
    let data = get(http, "/events", &query).await?;
    let rows: Vec<Value> = data
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| json!({
            "slug": e["slug"], "name": e["name"], "city": e["city"],
            "nextDate": e["nextDate"], "buyerTotalFrom": e["buyerTotalFrom"], "currency": e["currency"],
        }))
        .collect();
    Ok(Value::Array(rows))
}

pub async fn event_name(http: &reqwest::Client, slug: &str) -> Result<String, String> {
    let e = get(http, &format!("/events/{slug}"), &[]).await?;
    Ok(e["name"].as_str().unwrap_or(slug).to_string())
}

/// Disponibilidad sin `availableSeats` (puede ser enorme y el agente no la necesita).
pub async fn availability(http: &reqwest::Client, slug: &str) -> Result<Value, String> {
    let mut a = get(http, &format!("/events/{slug}/availability"), &[]).await?;
    for d in a["dates"].as_array_mut().into_iter().flatten() {
        for t in d["ticketTypes"].as_array_mut().into_iter().flatten() {
            if let Some(o) = t.as_object_mut() {
                o.remove("availableSeats");
            }
        }
    }
    Ok(a)
}

/// API B2B de FreeTicket para emitir la entrada pagada con belo. Todo sale de la config, nunca del
/// modelo: quién recibe la entrada es la persona dueña de la cuenta de belo.
pub struct B2b {
    pub base: String,
    pub key: String,
    pub workspace: Option<String>,
    pub buyer_name: String,
    pub buyer_email: String,
}

/// Solo con belo real y la API B2B configurada; si no, la orden queda simulada.
pub fn b2b() -> Option<B2b> {
    let var = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
    if std::env::var("BELO_MODE").as_deref() != Ok("real") {
        return None;
    }
    Some(B2b {
        base: var("FT_API_URL").unwrap_or_else(|| "https://admin.appfreeticket.com".into()),
        key: var("FT_API_KEY")?,
        workspace: var("FT_WORKSPACE_ID"),
        buyer_name: var("FT_BUYER_NAME")?,
        buyer_email: var("FT_BUYER_EMAIL")?,
    })
}

/// Venta pagada fuera de FreeTicket (`comp: false`): queda CONFIRMADA con un QR por entrada que le
/// llega al comprador. Devuelve el id de la venta.
pub async fn issue_sale(
    http: &reqwest::Client,
    b: &B2b,
    ticket_type_id: &str,
    qty: u32,
    notes: &str,
) -> Result<String, String> {
    let mut r = http
        .post(format!("{}/api/v1/sales", b.base.trim_end_matches('/')))
        .bearer_auth(&b.key)
        .timeout(std::time::Duration::from_secs(20))
        .json(&json!({
            "buyer": {"name": b.buyer_name, "email": b.buyer_email},
            "items": [{"ticketTypeId": ticket_type_id, "quantity": qty}],
            "channel": "WEB", "comp": false, "notes": notes,
        }));
    if let Some(ws) = &b.workspace {
        r = r.header("X-Workspace-Id", ws);
    }
    let res = r.send().await.map_err(|e| e.to_string())?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("FreeTicket {status}: {}", body["error"]));
    }
    let d = &body["data"];
    d["id"]
        .as_str()
        .or(d["sale"]["id"].as_str())
        .map(Into::into)
        .ok_or_else(|| "FreeTicket no devolvió el id de la venta".into())
}
