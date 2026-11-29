//! Billetera: simulada (estado dentro de AppState) o belo real (MCP de belo, async).
//! Contrato común: `balance`, `quote(monto, destino, memo)`, `status(id)`.
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;

/// Vida de una cotización (belo vence a los 15 min) y de una propuesta pendiente.
pub const TTL_SECS: u64 = 15 * 60;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Segundos Unix → "YYYY-MM-DDTHH:MM:SSZ" (algoritmo civil de H. Hinnant, sin dependencias).
pub fn iso_utc(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// "YYYY-MM-DDTHH:MM:SS[.fff][Z]" → segundos Unix (inversa de `iso_utc`).
// ponytail: ignora el huso (asume UTC); a escala de bloques de 30 días un desfase de horas no cambia nada.
pub fn parse_iso(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se) = (
        n(11..13).unwrap_or(0),
        n(14..16).unwrap_or(0),
        n(17..19).unwrap_or(0),
    );
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// Ingreso de un movimiento del historial de belo (en centavos), o None si no es plata que entró.
/// Cuenta depósitos y transferencias recibidas ya acreditadas. Una transferencia es recibida cuando
/// su comprobante no debita nada de la cuenta; sin comprobante no se cuenta (mejor quedarse corto).
pub fn incoming_cents(t: &Value) -> Option<i64> {
    if t["status"] != "success" {
        return None;
    }
    let received = match t["type"].as_str()? {
        "deposit" => true,
        "transfer" => {
            let debits = &t["receipt"]["debits"];
            !t["receipt"].is_null() && debits.as_array().is_none_or(|d| d.is_empty())
        }
        _ => false,
    };
    received
        .then(|| dec_to_cents(t["amount"].as_str()?, false))
        .flatten()
}

#[derive(Debug)]
pub struct Quote {
    pub id: String,
    pub approval_url: Option<String>,
    pub expires_at: u64,
}

/// Cotización de una conversión (belo_preview_swap). Todo en centavos; la tasa es el string de belo.
#[derive(Debug, Clone)]
pub struct SwapQuote {
    pub id: String,
    pub expires_at: u64,
    pub rate: String,
    pub fee: String,
    pub pay_cents: i64,
    pub get_cents: i64,
    /// (moneda de belo, centavos): qué saldos pagan.
    pub debits: Vec<(String, i64)>,
}

pub const ARS: &str = "ARGt";

/// "ARS"/"ARGt" → "ARGt"; "usdc" → "USDC". Solo pesos y dólares digitales.
pub fn norm_currency(c: &str) -> Option<&'static str> {
    match c.trim().to_uppercase().as_str() {
        "ARS" | "ARGT" => Some(ARS),
        "USDC" => Some("USDC"),
        "USDT" => Some("USDT"),
        _ => None,
    }
}

/// Lo que ve la gente y el agente: pesos son ARS.
pub fn show_currency(c: &str) -> &str {
    if c == ARS {
        "ARS"
    } else {
        c
    }
}

/// Tasa fija del modo simulado (pesos por dólar). `SIM_ARS_PER_USD`, 1200 por defecto.
pub fn sim_ars_per_usd() -> i64 {
    std::env::var("SIM_ARS_PER_USD")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(1_200)
}

/// Cotización de juguete con tasa entera (pesos por dólar): lo que recibe sale redondeado para abajo.
pub fn fixed_swap(id: String, from: &str, cents: i64, rate: i64) -> SwapQuote {
    let get = if from == ARS {
        cents / rate
    } else {
        cents.saturating_mul(rate)
    };
    SwapQuote {
        id,
        expires_at: now() + TTL_SECS,
        rate: format!("{rate}.00"),
        fee: "0.00".into(),
        pay_cents: cents,
        get_cents: get,
        debits: vec![(from.into(), cents)],
    }
}

#[derive(Debug, PartialEq, Clone)]
pub enum QuoteStatus {
    /// La persona todavía no aprobó en belo.
    AwaitingHuman,
    /// belo no tiene esa operación (una cotización que nunca se confirmó no aparece).
    Missing,
    /// Aprobada y liquidándose: la plata se está moviendo, nunca vence.
    Settling,
    /// Pagada; trae el monto que informó belo (centavos), si lo informó.
    Confirmed(Option<i64>),
    /// Venció o la persona la rechazó en belo: no se movió nada.
    Expired,
    /// belo dice que falló: no se movió nada.
    Failed(String),
    /// Respuesta que no sabemos leer: hay que revisar a mano.
    Unknown(String),
}

/// Errores de belo en palabras de la persona. Ninguno finge que se pagó.
#[derive(Debug, PartialEq, Clone)]
pub enum WalletError {
    NotConnected,
    NoPermission,
    RateLimited,
    Blocked,
    NotFound,
    /// belo dijo que no, claramente: no se movió plata.
    Rejected(String),
    /// Red caída, timeout o 5xx: no sabemos qué pasó.
    Ambiguous(String),
}

impl std::fmt::Display for WalletError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        use WalletError::*;
        match self {
            NotConnected => write!(f, "belo no está conectado: en el panel tocá «Conectar belo»"),
            NoPermission => write!(f, "falta un permiso en belo (para convertir y transferir hace falta «Operar»): reconectá belo desde el panel con «Conectar belo» y tildá «Operar»"),
            RateLimited => write!(f, "belo pidió esperar por demasiados pedidos: probá de nuevo en un minuto"),
            Blocked => write!(f, "belo bloqueó el pedido desde este servidor: hay que pedirle a belo que habilite el acceso"),
            NotFound => write!(f, "belo no encontró esa operación"),
            Rejected(e) => write!(f, "belo rechazó la operación ({e}); no se movió plata"),
            Ambiguous(e) => write!(f, "no se pudo saber qué pasó en belo ({e})"),
        }
    }
}

/// Texto de error de un tool de belo → error tipado.
pub fn classify(text: &str) -> WalletError {
    let t = text.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| t.contains(x));
    if has(&["insufficient_scope", "forbidden", "permission", "permiso"]) {
        WalletError::NoPermission
    } else if has(&["429", "rate", "too many"]) {
        WalletError::RateLimited
    } else if has(&["unauthorized", "invalid_token"]) {
        WalletError::NotConnected
    } else if has(&["not_found", "not found"]) {
        WalletError::NotFound
    } else {
        WalletError::Rejected(text.chars().take(200).collect())
    }
}

/// Centavos → string decimal ("1.23"), como pide belo (nunca floats).
pub fn cents_to_dec(c: i64) -> String {
    format!("{}.{:02}", c / 100, c % 100)
}

/// String decimal → centavos. `exact`: falla si hay algo distinto de cero después del 2.º decimal.
/// Sin `exact` trunca hacia abajo (un saldo nunca se muestra de más).
pub fn dec_to_cents(s: &str, exact: bool) -> Option<i64> {
    let (int, frac) = s.trim().split_once('.').unwrap_or((s.trim(), ""));
    if int.is_empty() || !int.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !frac.chars().all(|c| c.is_ascii_digit())
        || (exact && frac.chars().skip(2).any(|c| c != '0'))
    {
        return None;
    }
    let two: String = frac.chars().chain("00".chars()).take(2).collect();
    int.parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(two.parse().ok()?)
}

/// Una cotización solo se confirma si es exactamente lo que pasó las reglas.
fn check_preview(d: &Value, cents: i64, currency: &str) -> Result<(), WalletError> {
    let bad = |why: String| Err(WalletError::Rejected(format!("{why}: no se confirmó")));
    let want = cents_to_dec(cents);
    match d["amount"].as_str() {
        Some(a) if dec_to_cents(a, true) == Some(cents) => {}
        Some(a) => {
            return bad(format!(
                "belo cotizó {a} {currency} y la compra era de {want}"
            ))
        }
        None => return bad("belo no informó el monto de la cotización".into()),
    }
    if let Some(c) = d["currency"].as_str() {
        if c != currency {
            return bad(format!("belo cotizó en {c} y no en {currency}"));
        }
    }
    if let Some(f) = d["fee"].as_str() {
        if dec_to_cents(f, true) != Some(0) {
            return bad(format!(
                "belo cobra una comisión de {f} que las reglas no evaluaron"
            ));
        }
    }
    if let Some(debits) = d["debits"].as_array() {
        let mut total = 0i64;
        for x in debits {
            let cur = x["currency"].as_str().or(x["currencyCode"].as_str());
            let amt = x["amount"].as_str().and_then(|a| dec_to_cents(a, true));
            match (cur, amt) {
                (Some(c), Some(a)) if c == currency => total += a,
                _ => return bad(format!("belo debitaría de otro saldo ({x})")),
            }
        }
        if total != cents {
            return bad(format!(
                "belo debitaría {} en vez de {want}",
                cents_to_dec(total)
            ));
        }
    }
    Ok(())
}

/// Un llamado a un tool del MCP de belo. Lo implementan el cliente HTTP real y el belo falso de los tests.
pub trait BeloApi: Send + Sync {
    fn call(
        &self,
        tool: &str,
        args: Value,
    ) -> impl Future<Output = Result<Value, WalletError>> + Send;
}

/// belo envuelve casi todo en `data`.
fn data(v: &Value) -> &Value {
    if v["data"].is_object() {
        &v["data"]
    } else {
        v
    }
}

/// Link de aprobación: primer https de la respuesta cuyo host sea belo.app o *.belo.app
/// (el nombre del campo no está documentado; otro dominio nunca se muestra como link de pago).
pub fn find_https(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if is_belo_link(s) => Some(s.clone()),
        Value::Object(m) => m.values().find_map(find_https),
        Value::Array(a) => a.iter().find_map(find_https),
        _ => None,
    }
}

pub fn is_belo_link(s: &str) -> bool {
    reqwest::Url::parse(s).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str()
                .is_some_and(|h| h == "belo.app" || h.ends_with(".belo.app"))
    })
}

pub struct BeloWallet<A> {
    pub api: A,
    currency: String,
    address_type: String,
    // ponytail: caché por instancia (30 s) para no pedirle el saldo a belo cada vez que refresca el panel.
    balance_cache: std::sync::Mutex<Option<(i64, u64)>>,
    income_cache: std::sync::Mutex<Option<(i64, u64)>>,
}

impl<A: BeloApi> BeloWallet<A> {
    pub fn new(api: A, currency: &str, address_type: &str) -> Self {
        Self {
            api,
            currency: currency.into(),
            address_type: address_type.into(),
            balance_cache: Default::default(),
            income_cache: Default::default(),
        }
    }

    /// Lo cobrado en los últimos 30 días en la moneda configurada (base del saldo de entretenimiento).
    pub async fn income_30d(&self) -> Result<i64, WalletError> {
        if let Some((b, t)) = *self.income_cache.lock().unwrap() {
            if now() < t + 300 {
                return Ok(b);
            }
        }
        let total = self.income_since(30).await?;
        *self.income_cache.lock().unwrap() = Some((total, now()));
        Ok(total)
    }

    /// Cobros de los últimos `days` días en la moneda configurada, en centavos.
    pub async fn income_since(&self, days: u64) -> Result<i64, WalletError> {
        // ponytail: hasta 500 movimientos en 30 días; paginar sin tope si alguien los supera.
        let (ins, _) = self.incoming(now(), days, 5).await?;
        Ok(ins.iter().fold(0i64, |t, (_, c)| t.saturating_add(*c)))
    }

    /// Cobros (fecha Unix si belo la informó, centavos) desde hace `days` días, paginando hasta `pages`.
    /// El bool dice si quedaron páginas sin leer.
    async fn incoming(
        &self,
        at: u64,
        days: u64,
        pages: u64,
    ) -> Result<(Vec<(Option<u64>, i64)>, bool), WalletError> {
        let from = iso_utc(at.saturating_sub(days * 86_400));
        let mut out = vec![];
        for page in 1..=pages {
            let v = self
                .api
                .call(
                    "belo_list_transactions",
                    json!({"from": from, "currency": self.currency, "limit": 100, "page": page}),
                )
                .await?;
            for t in v["data"].as_array().into_iter().flatten() {
                if let Some(c) = incoming_cents(t) {
                    // ponytail: el nombre del campo de fecha no está documentado: se prueban los usuales.
                    let ts = ["createdAt", "created_at", "date"]
                        .iter()
                        .find_map(|k| parse_iso(t[k].as_str()?));
                    out.push((ts, c));
                }
            }
            if v["pagination"]["nextPage"].is_null() {
                return Ok((out, false));
            }
        }
        Ok((out, true))
    }

    /// Cobros por bloque de 30 días hacia atrás, del más viejo al más nuevo: UNA pasada paginada.
    pub async fn income_blocks(&self, months: u64) -> Result<Vec<i64>, WalletError> {
        // ponytail: 20 páginas = 2000 movimientos; si hay más se avisa en vez de devolver cobros de menos.
        let at = now();
        let (ins, more) = self.incoming(at, months * 30, 20).await?;
        if more {
            return Err(WalletError::Ambiguous(
                "hay más de 2000 movimientos: pedí menos meses".into(),
            ));
        }
        let mut blocks = vec![0i64; months as usize];
        for (ts, c) in ins {
            let ts = ts.ok_or_else(|| {
                WalletError::Ambiguous("belo no informó la fecha de un movimiento".into())
            })?;
            let i = (at.saturating_sub(ts) / (30 * 86_400)) as usize;
            if let Some(b) = blocks.get_mut(i) {
                *b = b.saturating_add(c);
            }
        }
        blocks.reverse();
        Ok(blocks)
    }

    /// Tasa anual de rendimiento (en %, tal como la informa belo) de la moneda configurada, si hay.
    pub async fn yield_rate(&self) -> Result<Option<String>, WalletError> {
        let v = self.api.call("belo_get_balances", json!({})).await?;
        let r = &v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["currencyCode"] == self.currency.as_str())
            .map(|c| c["yield"]["rate"].clone())
            .unwrap_or(Value::Null);
        Ok(match r {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    }

    /// Foto de solo lectura para perfilar a la persona: saldos con rendimiento, alcancías y cobros
    /// de 30 y 90 días. Las alcancías necesitan `vaults:read`; sin ese permiso vienen en null.
    pub async fn finances(&self) -> Result<Value, WalletError> {
        let bal = self.api.call("belo_get_balances", json!({})).await?;
        let balances: Vec<Value> = bal["data"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                json!({"moneda": c["currencyCode"], "disponible": c["available"],
                            "rendimiento": c["yield"], "ganado": c["earned"]})
            })
            .collect();
        let vaults = self
            .api
            .call("belo_list_vaults", json!({}))
            .await
            .ok()
            .map(|v| data(&v).clone());
        Ok(json!({
            "saldos": balances,
            "alcancias": vaults,
            "moneda_cobros": self.currency,
            "cobrado_30d": cents_to_dec(self.income_30d().await?),
            "cobrado_90d": cents_to_dec(self.income_since(90).await?),
        }))
    }

    pub async fn balance(&self) -> Result<i64, WalletError> {
        if let Some((b, t)) = *self.balance_cache.lock().unwrap() {
            if now() < t + 30 {
                return Ok(b);
            }
        }
        let v = self.api.call("belo_get_balances", json!({})).await?;
        let b = v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["currencyCode"] == self.currency.as_str())
            .and_then(|c| dec_to_cents(c["available"].as_str()?, false))
            .ok_or_else(|| {
                WalletError::Ambiguous(format!("belo no devolvió saldo en {}", self.currency))
            })?;
        *self.balance_cache.lock().unwrap() = Some((b, now()));
        Ok(b)
    }

    /// Saldo disponible de cualquier moneda (sin caché), hacia abajo.
    pub async fn balance_of(&self, cur: &str) -> Result<i64, WalletError> {
        let v = self.api.call("belo_get_balances", json!({})).await?;
        v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["currencyCode"] == cur)
            .and_then(|c| dec_to_cents(c["available"].as_str()?, false))
            .ok_or_else(|| WalletError::Ambiguous(format!("belo no devolvió saldo en {cur}")))
    }

    /// Cotiza (no debita nada). Se valida la cotización completa antes de devolverla:
    /// monto exacto, moneda, sin comisión y débitos solo de la moneda configurada por ese monto.
    pub async fn preview(&self, cents: i64, destination: &str) -> Result<Quote, WalletError> {
        if cents <= 0 {
            return Err(WalletError::Rejected("monto inválido".into()));
        }
        let amount = cents_to_dec(cents);
        let p = self
            .api
            .call(
                "belo_preview_transfer",
                json!({"address": destination, "addressType": self.address_type,
                       "currency": self.currency, "quoteAmount": amount,
                       "quoteCurrency": self.currency}),
            )
            .await?;
        let d = data(&p);
        let id = d["id"]
            .as_str()
            .ok_or_else(|| WalletError::Rejected("belo no devolvió la cotización".into()))?
            .to_string();
        check_preview(d, cents, &self.currency)?;
        Ok(Quote {
            id,
            approval_url: None,
            expires_at: now() + TTL_SECS,
        })
    }

    /// Pide la operación sin esperar: belo le pide la aprobación a la persona (app o link con código).
    /// Ambiguo (timeout) → Ok(None): el estado real lo dice belo_get_transaction.
    pub async fn confirm(&self, id: &str) -> Result<Option<String>, WalletError> {
        self.confirm_tool("belo_confirm_transfer", id).await
    }

    pub async fn swap_confirm(&self, id: &str) -> Result<Option<String>, WalletError> {
        self.confirm_tool("belo_confirm_swap", id).await
    }

    async fn confirm_tool(&self, tool: &str, id: &str) -> Result<Option<String>, WalletError> {
        match self
            .api
            .call(tool, json!({"transactionId": id, "waitForApproval": false}))
            .await
        {
            Ok(v) => Ok(find_https(&v)),
            Err(WalletError::Ambiguous(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Cotiza una conversión (no debita nada). `cents` está en la moneda `from`; el par es siempre
    /// "<dólar>/ARGt" y el tipo va respecto del dólar (base): pagar pesos = BUY, pagar dólares = SELL.
    /// Falla cerrado: sin débito exacto en `from` o sin saber cuánto se recibe, no hay cotización.
    // ponytail: la forma de la respuesta no está verificada contra belo real (la cuenta de prueba no tenía
    // saldo para cotizar): lo que se recibe se lee de `credits` [{currency, amount}] o de `receiveAmount`/`toAmount`.
    pub async fn swap_preview(
        &self,
        from: &str,
        to: &str,
        cents: i64,
    ) -> Result<SwapQuote, WalletError> {
        if cents <= 0 {
            return Err(WalletError::Rejected("monto inválido".into()));
        }
        let (dollar, ty) = if from == ARS {
            (to, "BUY")
        } else {
            (from, "SELL")
        };
        let p = self
            .api
            .call(
                "belo_preview_swap",
                json!({"pairCode": format!("{dollar}/{ARS}"), "quoteAmount": cents_to_dec(cents),
                       "quoteCurrency": from, "type": ty}),
            )
            .await?;
        let d = data(&p);
        let bad = |why: &str| Err(WalletError::Rejected(format!("{why}: no se confirmó")));
        let Some(id) = d["id"].as_str() else {
            return bad("belo no devolvió la cotización");
        };
        // Falla cerrado: cada dato que se muestra o se compara tiene que venir en la cotización.
        let legs = |k: &str, cur: &str, exact: bool| -> Option<i64> {
            let mut sum = 0i64;
            for x in d[k].as_array().filter(|a| !a.is_empty())? {
                let c = x["currency"].as_str().or(x["currencyCode"].as_str())?;
                (c == cur).then_some(())?; // una pata en otra moneda: no se entiende
                sum += dec_to_cents(x["amount"].as_str()?, exact)?;
            }
            Some(sum)
        };
        match legs("debits", from, true) {
            Some(t) if t == cents => {}
            Some(_) => return bad("belo debitaría algo distinto de lo pedido"),
            None => return bad("belo no informó qué saldo se debita"),
        }
        // Lo que se recibe es aproximado: con más de 2 decimales se trunca hacia abajo.
        let get = legs("credits", to, false)
            .or_else(|| {
                ["receiveAmount", "toAmount"]
                    .iter()
                    .find_map(|k| dec_to_cents(d[k].as_str()?, false))
            })
            .filter(|g| *g > 0);
        let Some(get_cents) = get else {
            return bad("belo no informó cuánto se recibe");
        };
        let expires_at = d["expiresAt"].as_str().and_then(parse_iso);
        let Some(expires_at) = expires_at.filter(|t| *t > now()) else {
            return bad("belo no informó un vencimiento vigente");
        };
        let fee = d["fee"]
            .as_str()
            .filter(|f| dec_to_cents(f, false).is_some());
        let rate = d["exchangeRate"]
            .as_str()
            .filter(|r| dec_to_cents(r, false).is_some());
        let (Some(fee), Some(rate)) = (fee, rate) else {
            return bad("belo no informó la comisión o la tasa");
        };
        Ok(SwapQuote {
            id: id.into(),
            expires_at,
            rate: rate.chars().take(40).collect(),
            fee: fee.chars().take(40).collect(),
            pay_cents: cents,
            get_cents,
            debits: vec![(from.to_string(), cents)],
        })
    }

    pub async fn quote(
        &self,
        cents: i64,
        destination: &str,
        _memo: &str,
    ) -> Result<Quote, WalletError> {
        let mut q = self.preview(cents, destination).await?;
        q.approval_url = self.confirm(&q.id).await?;
        Ok(q)
    }

    pub async fn status(&self, id: &str) -> Result<QuoteStatus, WalletError> {
        let v = match self
            .api
            .call("belo_get_transaction", json!({"transactionId": id}))
            .await
        {
            Err(WalletError::NotFound) => return Ok(QuoteStatus::Missing),
            r => r?,
        };
        let d = data(&v);
        let approval = d["approval"]["status"].as_str().or(d["approval"].as_str());
        Ok(match d["status"].as_str() {
            Some("success") => {
                QuoteStatus::Confirmed(d["amount"].as_str().and_then(|a| dec_to_cents(a, true)))
            }
            Some("failed") if matches!(approval, Some("expired" | "rejected")) => {
                QuoteStatus::Expired
            }
            Some("failed") => QuoteStatus::Failed(
                d["failureReason"]
                    .as_str()
                    .unwrap_or("la operación falló")
                    .into(),
            ),
            Some("awaiting_approval") => QuoteStatus::AwaitingHuman,
            Some("pending") => QuoteStatus::Settling,
            other => QuoteStatus::Unknown(format!("estado {}", other.unwrap_or("sin estado"))),
        })
    }
}

// ponytail: hay una sola billetera por proceso, el tamaño del enum no importa.
#[allow(clippy::large_enum_variant)]
/// La billetera que usa el servidor. La simulada vive dentro del estado (se persiste con él).
pub enum AnyWallet {
    Sim,
    Belo(BeloWallet<crate::belo_real::HttpMcp>),
    #[cfg(test)]
    Fake(BeloWallet<FakeBelo>),
}

impl AnyWallet {
    pub fn is_sim(&self) -> bool {
        matches!(self, AnyWallet::Sim)
    }

    pub async fn balance(&self, st: &Store) -> Result<i64, WalletError> {
        match self {
            AnyWallet::Sim => st
                .with(|s| s.wallet.balance())
                .await
                .map_err(WalletError::Ambiguous),
            AnyWallet::Belo(w) => w.balance().await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.balance().await,
        }
    }

    /// Saldo de una moneda, si se sabe. El simulado solo lleva USDC: del resto no sabe (None).
    pub async fn balance_of(&self, st: &Store, cur: &str) -> Result<Option<i64>, WalletError> {
        match self {
            AnyWallet::Sim if cur == "USDC" => self.balance(st).await.map(Some),
            AnyWallet::Sim => Ok(None),
            AnyWallet::Belo(w) => w.balance_of(cur).await.map(Some),
            #[cfg(test)]
            AnyWallet::Fake(w) => w.balance_of(cur).await.map(Some),
        }
    }

    /// Ingresos de 30 días. En modo simulado no hay historial: `SIM_INCOME_USD` (1000 por defecto).
    pub async fn income_30d(&self) -> Result<i64, WalletError> {
        match self {
            AnyWallet::Sim => Ok(std::env::var("SIM_INCOME_USD")
                .ok()
                .and_then(|v| dec_to_cents(&v, false))
                .unwrap_or(100_000)),
            AnyWallet::Belo(w) => w.income_30d().await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.income_30d().await,
        }
    }

    pub fn currency(&self) -> &str {
        match self {
            AnyWallet::Sim => "USDC",
            AnyWallet::Belo(w) => &w.currency,
            #[cfg(test)]
            AnyWallet::Fake(w) => &w.currency,
        }
    }

    /// Cobros por bloque de 30 días, del más viejo al más nuevo. Simulado: `SIM_INCOME_USD` en cada bloque.
    pub async fn income_blocks(&self, months: u64) -> Result<Vec<i64>, WalletError> {
        match self {
            AnyWallet::Sim => Ok(vec![self.income_30d().await?; months as usize]),
            AnyWallet::Belo(w) => w.income_blocks(months).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.income_blocks(months).await,
        }
    }

    /// Tasa anual (%) de rendimiento que informa belo. Simulado: no informa.
    pub async fn yield_rate(&self) -> Result<Option<String>, WalletError> {
        match self {
            AnyWallet::Sim => Ok(None),
            AnyWallet::Belo(w) => w.yield_rate().await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.yield_rate().await,
        }
    }

    /// Para `ver_finanzas`. En simulado solo hay el saldo y el ingreso de prueba.
    pub async fn finances(&self, st: &Store) -> Result<Value, WalletError> {
        match self {
            AnyWallet::Sim => Ok(json!({
                "modo": "simulado",
                "saldos": [{"moneda": "USDC", "disponible": cents_to_dec(self.balance(st).await?)}],
                "alcancias": null,
                "moneda_cobros": "USDC",
                "cobrado_30d": cents_to_dec(self.income_30d().await?),
                "cobrado_90d": null,
            })),
            AnyWallet::Belo(w) => w.finances().await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.finances().await,
        }
    }

    pub async fn quote(
        &self,
        st: &Store,
        cents: i64,
        dest: &str,
        memo: &str,
    ) -> Result<Quote, WalletError> {
        match self {
            AnyWallet::Sim => st
                .with(|s| s.wallet.quote(cents, dest, memo))
                .await
                .map_err(WalletError::Ambiguous)?
                .map_err(WalletError::Rejected),
            AnyWallet::Belo(w) => w.quote(cents, dest, memo).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.quote(cents, dest, memo).await,
        }
    }

    pub async fn preview(
        &self,
        st: &Store,
        cents: i64,
        dest: &str,
        memo: &str,
    ) -> Result<Quote, WalletError> {
        match self {
            AnyWallet::Sim => self.quote(st, cents, dest, memo).await,
            AnyWallet::Belo(w) => w.preview(cents, dest).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.preview(cents, dest).await,
        }
    }

    /// Cotiza una conversión. `keep`: en simulado, dejar la cotización registrada para poder confirmarla.
    pub async fn swap_preview(
        &self,
        st: &Store,
        from: &str,
        to: &str,
        cents: i64,
        keep: bool,
    ) -> Result<SwapQuote, WalletError> {
        match self {
            AnyWallet::Sim => {
                if cents <= 0 {
                    return Err(WalletError::Rejected("monto inválido".into()));
                }
                let mut q =
                    fixed_swap("BELO-SIM-COTIZACION".into(), from, cents, sim_ars_per_usd());
                if keep {
                    let r = st.with(|s| s.wallet.quote_swap(cents)).await;
                    q.id = r
                        .map_err(WalletError::Ambiguous)?
                        .map_err(WalletError::Rejected)?
                        .id;
                }
                Ok(q)
            }
            AnyWallet::Belo(w) => w.swap_preview(from, to, cents).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.swap_preview(from, to, cents).await,
        }
    }

    pub async fn swap_confirm(&self, id: &str) -> Result<Option<String>, WalletError> {
        match self {
            AnyWallet::Sim => Ok(None),
            AnyWallet::Belo(w) => w.swap_confirm(id).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.swap_confirm(id).await,
        }
    }

    /// Sim: la cotización ya quedó esperando el "código" en preview.
    pub async fn confirm(&self, id: &str) -> Result<Option<String>, WalletError> {
        match self {
            AnyWallet::Sim => Ok(None),
            AnyWallet::Belo(w) => w.confirm(id).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.confirm(id).await,
        }
    }

    pub async fn status(&self, st: &Store, id: &str) -> Result<QuoteStatus, WalletError> {
        match self {
            AnyWallet::Sim => st
                .with(|s| s.wallet.status(id))
                .await
                .map_err(WalletError::Ambiguous),
            AnyWallet::Belo(w) => w.status(id).await,
            #[cfg(test)]
            AnyWallet::Fake(w) => w.status(id).await,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SimWallet {
    usdc_cents: i64,
    next: u64,
    quotes: HashMap<String, SimQuote>,
}

#[derive(Serialize, Deserialize)]
struct SimQuote {
    cents: i64,
    confirmed: bool,
    expires_at: u64,
    /// Conversión: no toca el saldo USDC de prueba (ponytail: el simulado no lleva saldo en pesos).
    #[serde(default)]
    swap: bool,
}

impl SimWallet {
    pub fn new(usdc_cents: i64) -> Self {
        Self {
            usdc_cents,
            next: 0,
            quotes: HashMap::new(),
        }
    }

    pub fn balance(&self) -> i64 {
        self.usdc_cents
    }

    pub fn quote(&mut self, cents: i64, _destination: &str, _memo: &str) -> Result<Quote, String> {
        if cents <= 0 {
            return Err("Monto inválido".into());
        }
        self.next += 1;
        let id = format!("BELO-SIM-{:04}", self.next);
        let expires_at = now() + TTL_SECS;
        self.quotes.insert(
            id.clone(),
            SimQuote {
                cents,
                confirmed: false,
                expires_at,
                swap: false,
            },
        );
        Ok(Quote {
            id,
            approval_url: None,
            expires_at,
        })
    }

    pub fn quote_swap(&mut self, cents: i64) -> Result<Quote, String> {
        let q = self.quote(cents, "", "")?;
        if let Some(sq) = self.quotes.get_mut(&q.id) {
            sq.swap = true;
        }
        Ok(q)
    }

    pub fn status(&self, id: &str) -> QuoteStatus {
        match self.quotes.get(id) {
            None => QuoteStatus::Unknown("cotización desconocida".into()),
            Some(q) if q.confirmed => QuoteStatus::Confirmed(Some(q.cents)),
            Some(q) if now() >= q.expires_at => QuoteStatus::Expired,
            Some(_) => QuoteStatus::AwaitingHuman,
        }
    }

    /// Imita el paso "código por correo" de belo.
    pub fn confirm_sim(&mut self, id: &str) -> Result<(), String> {
        if self.status(id) != QuoteStatus::AwaitingHuman {
            return Err("La cotización ya no está esperando confirmación".into());
        }
        let q = self.quotes.get_mut(id).ok_or("cotización desconocida")?;
        if !q.swap {
            if q.cents > self.usdc_cents {
                return Err("saldo insuficiente".into());
            }
            self.usdc_cents -= q.cents;
        }
        q.confirmed = true;
        Ok(())
    }

    #[cfg(test)]
    pub fn force_expire(&mut self, id: &str) {
        if let Some(q) = self.quotes.get_mut(id) {
            q.expires_at = 0;
        }
    }
}

/// COP → centavos de USD, redondeando hacia arriba (nunca cobrar de menos).
pub fn cop_to_cents(cop: i64, cop_per_usd: i64) -> i64 {
    cop.saturating_mul(100).saturating_add(cop_per_usd - 1) / cop_per_usd
}

#[derive(Serialize)]
pub struct WalletView {
    pub usdc_cents: Option<i64>,
    pub error: Option<String>,
    pub cop_per_usd: i64,
    pub sim: bool,
}

/// belo falso para tests: imita las respuestas del MCP de belo (forma relevada en docs/belo-mcp.md).
#[cfg(test)]
#[derive(Default)]
pub struct FakeBelo {
    pub s: std::sync::Mutex<FakeState>,
}

#[cfg(test)]
#[derive(Default)]
pub struct FakeState {
    pub usdc: String,
    /// id → (monto, status, approval)
    pub txs: HashMap<String, (String, String, Option<String>)>,
    /// El próximo llamado a este tool falla así.
    pub fail: HashMap<String, WalletError>,
    /// El preview devuelve otro monto (belo re-cotizó).
    pub skew_amount: Option<String>,
    pub calls: Vec<String>,
    /// Tasa anual (%) de USDC que informa el falso; None = sin rendimiento.
    pub rate: Option<String>,
    /// El próximo preview de swap devuelve que se recibe esto (belo empeoró la tasa).
    pub swap_get: Option<String>,
    /// El preview de swap sale sin este campo de `data`.
    pub swap_drop: Option<String>,
}

#[cfg(test)]
impl FakeBelo {
    pub fn with_usdc(usdc: &str) -> Self {
        let f = Self::default();
        f.s.lock().unwrap().usdc = usdc.into();
        f
    }
    pub fn set(&self, id: &str, status: &str, approval: Option<&str>) {
        let mut s = self.s.lock().unwrap();
        let t = s.txs.get_mut(id).unwrap();
        t.1 = status.into();
        t.2 = approval.map(Into::into);
    }
}

#[cfg(test)]
impl BeloApi for FakeBelo {
    async fn call(&self, tool: &str, a: Value) -> Result<Value, WalletError> {
        let mut s = self.s.lock().unwrap();
        s.calls.push(tool.into());
        if let Some(e) = s.fail.remove(tool) {
            return Err(e);
        }
        match tool {
            "belo_get_balances" => Ok(json!({"data": [
                {"currencyCode": "USDT", "available": "9.000000"},
                {"currencyCode": "USDC", "available": s.usdc,
                 "yield": s.rate.as_ref().map(|r| json!({"rate": r}))},
                {"currencyCode": "ARGt", "available": "1000000.00"}]})),
            "belo_preview_transfer" => {
                let id = format!("00000000-0000-4000-8000-{:012}", s.txs.len() + 1);
                let amount = s
                    .skew_amount
                    .clone()
                    .unwrap_or_else(|| a["quoteAmount"].as_str().unwrap().into());
                s.txs
                    .insert(id.clone(), (amount.clone(), "preview".into(), None));
                Ok(
                    json!({"data": {"id": id, "amount": amount, "fee": "0.00", "exchangeRate": "1",
                                   "expiresAt": "2026-11-28T00:15:00Z", "debits": [{"currency": "USDC", "amount": amount}]}}),
                )
            }
            "belo_preview_swap" => {
                let id = format!("00000000-0000-4000-8000-{:012}", s.txs.len() + 1);
                let pay = a["quoteAmount"].as_str().unwrap().to_string();
                let from = a["quoteCurrency"].as_str().unwrap().to_string();
                let dollar = a["pairCode"].as_str().unwrap().split('/').next().unwrap();
                let to = if from == "ARGt" { dollar } else { "ARGt" };
                let p = dec_to_cents(&pay, true).unwrap();
                let get = s.swap_get.clone().unwrap_or_else(|| {
                    cents_to_dec(if from == "ARGt" { p / 1_000 } else { p * 1_000 })
                });
                s.txs
                    .insert(id.clone(), (pay.clone(), "preview".into(), None));
                let mut d = json!({"id": id, "fee": "0.00", "exchangeRate": "1000.00",
                                   "expiresAt": iso_utc(now() + TTL_SECS),
                                   "debits": [{"currency": from, "amount": pay}],
                                   "credits": [{"currency": to, "amount": get}]});
                if let Some(k) = &s.swap_drop {
                    d.as_object_mut().unwrap().remove(k);
                }
                Ok(json!({ "data": d }))
            }
            "belo_confirm_transfer" | "belo_confirm_swap" => {
                let id = a["transactionId"].as_str().unwrap();
                let t = s.txs.get_mut(id).ok_or(WalletError::NotFound)?;
                t.1 = "awaiting_approval".into();
                t.2 = Some("awaiting".into());
                Ok(json!({"data": {"id": id, "status": "awaiting_approval",
                                   "avatar": "https://evil.example/x.png",
                                   "approvalUrl": format!("https://app.belo.app/approve/{id}")}}))
            }
            "belo_list_transactions" => Ok(json!({"data": [
                {"type": "deposit", "status": "success", "amount": "400.00", "createdAt": iso_utc(now() - 86_400)},
                {"type": "transfer", "status": "success", "amount": "100.50", "receipt": {"debits": []},
                 "createdAt": iso_utc(now() - 35 * 86_400)},
                {"type": "transfer", "status": "success", "amount": "50.00", "createdAt": iso_utc(now() - 86_400),
                 "receipt": {"debits": [{"currency": "USDC", "amount": "50.00"}]}},
                {"type": "deposit", "status": "pending", "amount": "999.00"}],
                "pagination": {"nextPage": null}})),
            "belo_get_transaction" => {
                let id = a["transactionId"].as_str().unwrap();
                let t = s
                    .txs
                    .get(id)
                    .filter(|t| t.1 != "preview")
                    .ok_or(WalletError::NotFound)?;
                Ok(json!({"data": {"id": id, "status": t.1, "approval": t.2, "amount": t.0}}))
            }
            _ => Err(WalletError::Rejected(format!("tool desconocido {tool}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::AppState;

    #[test]
    fn iso_dates_and_income() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_709_164_800), "2024-02-29T00:00:00Z"); // bisiesto
        assert_eq!(iso_utc(1_795_865_405), "2026-11-28T11:30:05Z");
        for t in [0, 1_709_164_800, 1_795_865_405] {
            assert_eq!(parse_iso(&iso_utc(t)), Some(t));
        }
        assert_eq!(parse_iso("2026-11-28T11:30:05.123Z"), Some(1_795_865_405));
        assert_eq!(parse_iso("ayer"), None);
        let no =
            json!({"type": "transfer", "status": "success", "amount": "5.00", "receipt": null});
        assert_eq!(incoming_cents(&no), None); // sin comprobante no se cuenta
        let swap = json!({"type": "swap", "status": "success", "amount": "5.00"});
        assert_eq!(incoming_cents(&swap), None);
    }

    #[tokio::test]
    async fn income_counts_only_money_in() {
        // 400 depósito + 100.50 transferencia recibida; la enviada y el pendiente no cuentan.
        let w = BeloWallet::new(FakeBelo::with_usdc("10.00"), "USDC", "belotag");
        assert_eq!(w.income_30d().await.unwrap(), 50_050);
        // ver_finanzas: saldos como string, cobros de 30 y 90 días, alcancías null sin permiso.
        let f = w.finances().await.unwrap();
        assert_eq!(f["saldos"][1]["disponible"], "10.00");
        assert_eq!(f["cobrado_30d"], "500.50");
        assert!(f["cobrado_90d"].is_string() && f["alcancias"].is_null());
    }

    #[test]
    fn rounds_up() {
        assert_eq!(cop_to_cents(100_710, 4_000), 2_518); // 25.1775 → 25.18
        assert_eq!(cop_to_cents(4_000, 4_000), 100);
    }

    #[test]
    fn decimals_never_use_floats() {
        assert_eq!(cents_to_dec(105), "1.05");
        assert_eq!(cents_to_dec(10_000), "100.00");
        assert_eq!(dec_to_cents("1.05", true), Some(105));
        assert_eq!(dec_to_cents("1.050000", true), Some(105));
        assert_eq!(dec_to_cents("1.059", true), None); // no se redondea un monto a cobrar
        assert_eq!(dec_to_cents("1.059999", false), Some(105)); // saldo: hacia abajo
        assert_eq!(dec_to_cents("7", true), Some(700));
        assert_eq!(dec_to_cents("-1.00", true), None);
        assert_eq!(dec_to_cents("1e3", true), None);
        assert_eq!(dec_to_cents("", true), None);
    }

    #[test]
    fn preview_must_match_exactly_and_link_must_be_belo() {
        let ok = json!({"amount": "10.00", "currency": "USDC", "fee": "0.00",
                        "debits": [{"currency": "USDC", "amount": "10.00"}]});
        assert!(check_preview(&ok, 1_000, "USDC").is_ok());
        let mut bad = vec![];
        for (k, v) in [
            ("amount", json!("10.01")),
            ("amount", json!(10)),
            ("currency", json!("USDT")),
            ("fee", json!("0.10")),
            ("debits", json!([{"currency": "USDT", "amount": "10.00"}])),
            (
                "debits",
                json!([{"currency": "USDC", "amount": "10.00"}, {"currency": "USDC", "amount": "1.00"}]),
            ),
        ] {
            let mut d = ok.clone();
            d[k] = v;
            bad.push(check_preview(&d, 1_000, "USDC"));
        }
        let mut d = ok.clone();
        d.as_object_mut().unwrap().remove("amount");
        bad.push(check_preview(&d, 1_000, "USDC"));
        assert!(
            bad.iter()
                .all(|r| matches!(r, Err(WalletError::Rejected(_)))),
            "{bad:?}"
        );
        assert!(
            is_belo_link("https://app.belo.app/approve/1") && is_belo_link("https://belo.app/x")
        );
        for u in [
            "http://app.belo.app/x",
            "https://evil.example/belo.app",
            "https://belo.app.evil.com/x",
            "javascript:alert(1)",
        ] {
            assert!(!is_belo_link(u), "{u}");
        }
        let v = json!({"avatar": "https://evil.example/a.png", "approvalUrl": "https://app.belo.app/a"});
        assert_eq!(find_https(&v).as_deref(), Some("https://app.belo.app/a"));
    }

    #[test]
    fn classifies_belo_errors() {
        assert_eq!(
            classify("insufficient_scope: transfers:initiate"),
            WalletError::NoPermission
        );
        assert_eq!(
            classify("HTTP 429 Too Many Requests"),
            WalletError::RateLimited
        );
        assert_eq!(classify("not_found"), WalletError::NotFound);
        assert!(matches!(
            classify("insufficient_funds"),
            WalletError::Rejected(_)
        ));
        // los mensajes son para la persona: dicen qué hacer
        assert!(WalletError::NoPermission.to_string().contains("Operar"));
        assert!(WalletError::NotConnected
            .to_string()
            .contains("Conectar belo"));
    }

    fn fake() -> AnyWallet {
        AnyWallet::Fake(BeloWallet::new(
            FakeBelo::with_usdc("150.004200"),
            "USDC",
            "BELOTAG",
        ))
    }

    /// La persona aprueba en belo (sim: código por correo; falso: la app de belo).
    async fn human_approves(w: &AnyWallet, st: &Store, id: &str) {
        match w {
            AnyWallet::Sim => st
                .with(|s| s.wallet.confirm_sim(id))
                .await
                .unwrap()
                .unwrap(),
            AnyWallet::Fake(f) => f.api.set(id, "success", Some("approved")),
            AnyWallet::Belo(_) => unreachable!(),
        }
    }

    async fn let_expire(w: &AnyWallet, st: &Store, id: &str) {
        match w {
            AnyWallet::Sim => st.with(|s| s.wallet.force_expire(id)).await.unwrap(),
            AnyWallet::Fake(f) => f.api.set(id, "failed", Some("expired")),
            AnyWallet::Belo(_) => unreachable!(),
        }
    }

    /// Misma batería contra la simulada y contra el belo falso.
    #[tokio::test]
    async fn wallet_contract_battery() {
        for w in [AnyWallet::Sim, fake()] {
            let st = Store::mem(AppState::from_env());
            assert_eq!(
                w.balance(&st).await.unwrap(),
                15_000,
                "saldo en centavos, hacia abajo"
            );
            assert!(w.quote(&st, 0, "d", "m").await.is_err());

            let q = w.quote(&st, 2_000, "d", "m").await.unwrap();
            assert!(q.expires_at > now());
            assert_eq!(
                w.status(&st, &q.id).await.unwrap(),
                QuoteStatus::AwaitingHuman
            );
            human_approves(&w, &st, &q.id).await;
            assert_eq!(
                w.status(&st, &q.id).await.unwrap(),
                QuoteStatus::Confirmed(Some(2_000))
            );

            let q2 = w.quote(&st, 1_000, "d", "m").await.unwrap();
            let_expire(&w, &st, &q2.id).await;
            assert_eq!(w.status(&st, &q2.id).await.unwrap(), QuoteStatus::Expired);
        }
    }

    #[tokio::test]
    async fn fake_belo_errors_are_clear_and_never_pretend_to_pay() {
        let st = Store::mem(AppState::from_env());
        let AnyWallet::Fake(w) = fake() else {
            unreachable!()
        };
        let w = AnyWallet::Fake(w);
        let f = |e: WalletError, tool: &str| {
            if let AnyWallet::Fake(b) = &w {
                b.api.s.lock().unwrap().fail.insert(tool.into(), e);
            }
        };
        for e in [
            WalletError::Blocked,
            WalletError::RateLimited,
            WalletError::NoPermission,
        ] {
            f(e.clone(), "belo_preview_transfer");
            assert_eq!(w.quote(&st, 100, "d", "m").await.unwrap_err(), e);
        }
        // confirm rechazado claro (p. ej. sin permiso «Operar»): error, nada pedido
        f(WalletError::NoPermission, "belo_confirm_transfer");
        assert_eq!(
            w.quote(&st, 100, "d", "m").await.unwrap_err(),
            WalletError::NoPermission
        );
        // confirm ambiguo (timeout): se sigue con el id y el estado real lo dice belo
        f(
            WalletError::Ambiguous("timeout".into()),
            "belo_confirm_transfer",
        );
        let q = w.quote(&st, 100, "d", "m").await.unwrap();
        assert_eq!(w.status(&st, &q.id).await.unwrap(), QuoteStatus::Missing);
        // belo re-cotizó otro monto: no se confirma
        if let AnyWallet::Fake(b) = &w {
            b.api.s.lock().unwrap().skew_amount = Some("1.50".into());
        }
        assert!(matches!(
            w.quote(&st, 100, "d", "m").await,
            Err(WalletError::Rejected(_))
        ));
        // aprobado y liquidándose: Settling (nunca vence), link https
        if let AnyWallet::Fake(b) = &w {
            b.api.s.lock().unwrap().skew_amount = None;
        }
        let q = w.quote(&st, 100, "d", "m").await.unwrap();
        assert!(q.approval_url.unwrap().starts_with("https://"));
        if let AnyWallet::Fake(b) = &w {
            b.api.set(&q.id, "pending", Some("approved"));
        }
        assert_eq!(w.status(&st, &q.id).await.unwrap(), QuoteStatus::Settling);
        if let AnyWallet::Fake(b) = &w {
            b.api.set(&q.id, "failed", None);
        }
        assert!(matches!(
            w.status(&st, &q.id).await.unwrap(),
            QuoteStatus::Failed(_)
        ));
    }
}
