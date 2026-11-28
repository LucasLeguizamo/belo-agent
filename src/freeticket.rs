//! Catálogo real de FreeTicket (API pública, solo lectura).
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
