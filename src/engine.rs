//! Núcleo: estado, propuestas y reglas. Lo llaman por igual el chat del panel y (luego) el MCP.
//! Un agente externo solo puede `propose` y consultar; aprobar/rechazar/confirmar/editar reglas es del panel.
use crate::agent::cop;
use crate::belo::{self, cop_to_cents, QuoteStatus, SimWallet, Wallet, TTL_SECS};
use crate::freeticket;
use crate::policy::{self, usd, Decision};
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const PANEL_AGENT: &str = "Claude (panel)";
/// Topes para que el estado (un solo valor en Upstash, ~1 MB) no crezca sin límite.
pub const MAX_CLOSED: usize = 100;
pub const MAX_LOG: usize = 200;

/// Propuestas abiertas (pendientes + esperando belo) que puede tener un mismo agente.
pub fn max_open_per_agent() -> usize {
    std::env::var("MAX_OPEN_PER_AGENT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(3)
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    PendingHuman,
    AwaitingBelo,
    Executed,
    Rejected,
    Expired,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Proposal {
    pub id: u64,
    pub agent: String,
    pub status: Status,
    pub event_name: String,
    pub event_slug: String,
    pub starts_at: String,
    pub ticket_type: String,
    pub quantity: u32,
    pub total_cop: i64,
    pub total_cents: i64,
    pub reason: String,
    pub why_approval: String,
    /// Resultado final (motivo de rechazo/vencimiento o comprobante).
    pub note: String,
    pub created_at: u64,
    /// Vence la aprobación humana (PendingHuman) o la cotización (AwaitingBelo).
    pub expires_at: u64,
    pub quote_id: Option<String>,
    pub approval_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct LogEntry {
    pub ts: u64,
    pub kind: String,
    pub agent: String,
    pub text: String,
}

/// Todo el estado que se persiste (Upstash) o vive en memoria. La historia del chat va aparte, por sesión.
#[derive(Serialize, Deserialize)]
pub struct AppState {
    pub rules: policy::Rules,
    // ponytail: solo billetera simulada; con belo real pasa a enum/async (ver belo.rs).
    pub wallet: SimWallet,
    pub cop_per_usd: i64,
    /// Sale de la config, nunca se persiste.
    #[serde(skip)]
    pub destination: String,
    pub spent_cents: i64,
    pub proposals: Vec<Proposal>,
    pub log: Vec<LogEntry>,
    pub next_id: u64,
}

/// Compra ya cotizada con datos reales de FreeTicket (el precio nunca viene del modelo).
pub struct Priced {
    pub event_name: String,
    pub event_slug: String,
    pub starts_at: String,
    pub ticket_type: String,
    pub quantity: u32,
    pub total_cop: i64,
    pub total_cents: i64,
}

impl AppState {
    pub fn new(
        rules: policy::Rules,
        wallet: SimWallet,
        cop_per_usd: i64,
        destination: String,
    ) -> Self {
        Self {
            rules,
            wallet,
            cop_per_usd,
            destination,
            spent_cents: 0,
            proposals: vec![],
            log: vec![],
            next_id: 0,
        }
    }

    /// Config que no se persiste: se relee del entorno en cada carga.
    pub fn apply_env(&mut self) {
        self.cop_per_usd = std::env::var("COP_PER_USD")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|v| *v > 0)
            .unwrap_or(4_000);
        // Fijo por config: nunca sale del modelo ni de un agente externo.
        self.destination =
            std::env::var("BELO_DESTINATION").unwrap_or_else(|_| "sim-caja-freeticket".into());
    }

    pub fn from_env() -> Self {
        let mut s = Self::new(
            policy::Rules {
                budget_cents: 10_000,
                auto_approve_max_cents: 3_000,
                max_tickets: 4,
                paused: false,
            },
            SimWallet::new(15_000),
            4_000,
            String::new(),
        );
        s.apply_env();
        s
    }

    pub fn log(&mut self, kind: &str, agent: &str, text: String) {
        self.log.push(LogEntry {
            ts: belo::now(),
            kind: kind.into(),
            agent: agent.into(),
            text,
        });
    }

    /// Se queda con las propuestas abiertas, las últimas MAX_CLOSED cerradas y las últimas MAX_LOG entradas.
    /// Se llama antes de guardar, nunca en medio de una operación (cambia índices).
    pub fn prune(&mut self) {
        let open = |p: &Proposal| matches!(p.status, Status::PendingHuman | Status::AwaitingBelo);
        let closed = self.proposals.iter().filter(|p| !open(p)).count();
        let mut drop = closed.saturating_sub(MAX_CLOSED);
        self.proposals.retain(|p| {
            if drop > 0 && !open(p) {
                drop -= 1;
                return false;
            }
            true
        });
        let extra = self.log.len().saturating_sub(MAX_LOG);
        self.log.drain(..extra);
    }

    /// (pendientes + esperando belo, solo esperando belo), sin contar `except`.
    fn inflight(&self, except: Option<u64>) -> (i64, i64) {
        let sum = |s: Status| -> i64 {
            self.proposals
                .iter()
                .filter(|p| p.status == s && Some(p.id) != except)
                .map(|p| p.total_cents)
                .sum()
        };
        let awaiting = sum(Status::AwaitingBelo);
        (awaiting + sum(Status::PendingHuman), awaiting)
    }

    fn evaluate(&self, p: &Proposal) -> Decision {
        let (inflight, awaiting) = self.inflight(Some(p.id));
        policy::evaluate(
            &self.rules,
            self.spent_cents + inflight,
            self.wallet.balance() - awaiting,
            p.total_cents,
            p.quantity,
        )
    }

    /// Vencimiento y confirmaciones se resuelven al leer: sin tareas de fondo.
    pub fn sweep(&mut self) {
        self.sweep_at(belo::now());
    }

    pub fn sweep_at(&mut self, now: u64) {
        for i in 0..self.proposals.len() {
            let p = self.proposals[i].clone();
            match p.status {
                Status::AwaitingBelo => {
                    match self.wallet.status(p.quote_id.as_deref().unwrap_or("")) {
                        QuoteStatus::Confirmed => self.settle(i),
                        QuoteStatus::Failed(e) => {
                            self.close(i, Status::Rejected, "error", format!("belo falló: {e}"))
                        }
                        QuoteStatus::Expired => self.expire(i),
                        QuoteStatus::AwaitingHuman if now >= p.expires_at => self.expire(i),
                        QuoteStatus::AwaitingHuman => {}
                    }
                }
                Status::PendingHuman if now >= p.expires_at => self.expire(i),
                _ => {}
            }
        }
    }

    fn expire(&mut self, i: usize) {
        let p = &self.proposals[i];
        let t = format!(
            "Venció sin confirmarse: {} × {} para {}. No se movió plata.",
            p.quantity, p.ticket_type, p.event_name
        );
        self.close(i, Status::Expired, "vencida", t);
    }

    fn close(&mut self, i: usize, status: Status, kind: &str, text: String) {
        let p = &mut self.proposals[i];
        p.status = status;
        p.note = text.clone();
        let agent = p.agent.clone();
        self.log(kind, &agent, text);
    }

    /// belo confirmó: recién acá la plata cuenta como gastada.
    fn settle(&mut self, i: usize) {
        let p = self.proposals[i].clone();
        self.spent_cents += p.total_cents;
        // ponytail: orden simulada; la real es POST /api/public/orders de FreeTicket.
        let text = format!(
            "Compré {} × {} para {} ({}). Pagué {} = {} de tu saldo USDC en Belo (tasa simulada {} COP/USD). \
             Por qué: {}. Confirmación {} en belo. Orden FT-SIM-{:04}. Te quedan {} de presupuesto.",
            p.quantity, p.ticket_type, p.event_name,
            p.starts_at.replace('T', " ").get(..16).unwrap_or(""),
            cop(p.total_cop), usd(p.total_cents), self.cop_per_usd, p.reason,
            p.quote_id.as_deref().unwrap_or("?"), p.id,
            usd(self.rules.budget_cents - self.spent_cents),
        );
        self.close(i, Status::Executed, "compra", text);
    }

    /// Pide la cotización a la billetera; el destino sale de la config.
    fn open_quote(&mut self, i: usize) {
        let (cents, id) = (self.proposals[i].total_cents, self.proposals[i].id);
        match self
            .wallet
            .quote(cents, &self.destination, &format!("belo-agent #{id}"))
        {
            Ok(q) => {
                let p = &mut self.proposals[i];
                p.status = Status::AwaitingBelo;
                p.quote_id = Some(q.id);
                // El link lo muestra el panel como <a href>: solo https (nada de javascript:).
                p.approval_url = safe_link(q.approval_url);
                p.expires_at = q.expires_at;
                let t = format!(
                    "{} × {} para {} ({}): esperando tu confirmación en belo.",
                    p.quantity,
                    p.ticket_type,
                    p.event_name,
                    usd(p.total_cents)
                );
                let agent = p.agent.clone();
                self.log("esperando", &agent, t);
            }
            Err(e) => self.close(i, Status::Rejected, "error", format!("belo no cotizó: {e}")),
        }
    }

    /// Un agente propone. Resultado en texto para el agente; el estado queda en `proposals`.
    pub fn submit(&mut self, agent: &str, pr: Priced, reason: String) -> String {
        let now = belo::now();
        self.sweep_at(now);
        // Reintento del agente (timeout, doble llamada): no abre una segunda cotización igual.
        if let Some(d) = self.proposals.iter().find(|p| {
            matches!(p.status, Status::PendingHuman | Status::AwaitingBelo)
                && p.agent == agent
                && p.event_slug == pr.event_slug
                && p.ticket_type == pr.ticket_type
                && p.quantity == pr.quantity
        }) {
            return format!(
                "YA EXISTE la propuesta {} idéntica en estado {:?}: no se creó otra. Consultá su estado.",
                d.id, d.status
            );
        }
        let open = self
            .proposals
            .iter()
            .filter(|p| {
                p.agent == agent && matches!(p.status, Status::PendingHuman | Status::AwaitingBelo)
            })
            .count();
        let cap = max_open_per_agent();
        if open >= cap {
            return format!(
                "LÍMITE: ya tenés {open} propuestas abiertas (máximo {cap}). No se creó otra. \
                 Esperá a que la persona apruebe, rechace o deje vencer alguna (15 min) y consultá con estado_compra."
            );
        }
        self.next_id += 1;
        let p = Proposal {
            id: self.next_id,
            agent: agent.into(),
            status: Status::PendingHuman,
            event_name: pr.event_name,
            event_slug: pr.event_slug,
            starts_at: pr.starts_at,
            ticket_type: pr.ticket_type,
            quantity: pr.quantity,
            total_cop: pr.total_cop,
            total_cents: pr.total_cents,
            reason,
            why_approval: String::new(),
            note: String::new(),
            created_at: now,
            expires_at: now + TTL_SECS,
            quote_id: None,
            approval_url: None,
        };
        let id = p.id;
        let d = self.evaluate(&p);
        let i = self.proposals.len();
        self.proposals.push(p);
        let p = &self.proposals[i];
        let what = format!(
            "{} × {} para {} por {} ({})",
            p.quantity,
            p.ticket_type,
            p.event_name,
            cop(p.total_cop),
            usd(p.total_cents)
        );
        match d {
            Decision::Auto => {
                self.open_quote(i);
                let p = &self.proposals[i];
                if p.status == Status::AwaitingBelo {
                    format!("EN ESPERA DE BELO (propuesta {id}). Dentro de las reglas; falta que el usuario confirme en belo. Consultá el estado con la propuesta {id}.")
                } else {
                    format!("RECHAZADA (propuesta {id}): {}", p.note)
                }
            }
            Decision::NeedsApproval(why) => {
                self.proposals[i].why_approval = why.clone();
                self.log(
                    "pendiente",
                    agent,
                    format!("Quiero comprar {what}. Necesito tu aprobación: {why}"),
                );
                format!("PENDIENTE de aprobación humana (propuesta {id}). Motivo: {why}")
            }
            Decision::Reject(why) => {
                self.close(
                    i,
                    Status::Rejected,
                    "rechazada",
                    format!("No compré {what}: {why}"),
                );
                format!("RECHAZADA por las reglas del usuario (propuesta {id}): {why}")
            }
        }
    }

    fn find(&self, id: u64, want: Status) -> Result<usize, String> {
        let i = self
            .proposals
            .iter()
            .position(|p| p.id == id)
            .ok_or("No existe esa propuesta")?;
        let s = self.proposals[i].status;
        if s != want {
            return Err(format!(
                "La propuesta {id} está en estado {s:?}, no en {want:?}"
            ));
        }
        Ok(i)
    }

    /// El humano aprobó: se vuelven a evaluar las reglas con el estado de ahora.
    /// Pausa, saldo y cantidad son duros; límite y presupuesto son blandos (la aprobación humana los levanta).
    pub fn approve(&mut self, id: u64) -> Result<String, String> {
        self.sweep();
        let i = self.find(id, Status::PendingHuman)?;
        if let Decision::Reject(why) = self.evaluate(&self.proposals[i]) {
            let t = format!("La aprobaste, pero ya no se puede comprar: {why}");
            self.close(i, Status::Rejected, "rechazada", t.clone());
            return Ok(t);
        }
        self.open_quote(i);
        let p = &self.proposals[i];
        Ok(if p.status == Status::AwaitingBelo {
            format!("Aprobaste la propuesta {id}: falta tu confirmación en belo.")
        } else {
            p.note.clone()
        })
    }

    pub fn reject(&mut self, id: u64) -> Result<String, String> {
        self.sweep();
        let i = self.find(id, Status::PendingHuman)?;
        let p = &self.proposals[i];
        let t = format!(
            "Rechazaste la compra de {} × {} para {}. No se movió plata.",
            p.quantity, p.ticket_type, p.event_name
        );
        self.close(i, Status::Rejected, "rechazada", t.clone());
        Ok(t)
    }

    /// Solo modo simulado: imita el código por correo de belo.
    pub fn confirm(&mut self, id: u64) -> Result<String, String> {
        self.sweep();
        let i = self.find(id, Status::AwaitingBelo)?;
        let q = self.proposals[i].quote_id.clone().unwrap_or_default();
        self.wallet.confirm_sim(&q)?;
        self.sweep();
        Ok(self.proposals[i].note.clone())
    }

    pub fn status_of(&self, id: u64) -> String {
        let s = self.proposals.iter().find(|p| p.id == id).map(|p| p.status);
        serde_json::to_value(s)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    /// Consulta para agentes externos.
    pub fn status(&mut self, id: u64) -> Option<Value> {
        self.sweep();
        self.proposals.iter().find(|p| p.id == id).map(|p| {
            json!({
                "id": p.id, "agent": p.agent, "status": p.status, "note": p.note,
                "total_usd": usd(p.total_cents), "expires_at": p.expires_at,
                "approval_url": p.approval_url,
            })
        })
    }

    pub fn rules_json(&self) -> Value {
        json!({
            "budget": usd(self.rules.budget_cents),
            "spent": usd(self.spent_cents),
            "auto_approve_max": usd(self.rules.auto_approve_max_cents),
            "max_tickets": self.rules.max_tickets,
            "paused": self.rules.paused,
        })
    }
}

fn safe_link(u: Option<String>) -> Option<String> {
    u.filter(|u| u.starts_with("https://"))
}

/// Falla rápido al arrancar si la config no sirve.
pub fn config_check() -> Result<(), String> {
    let var = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
    crate::mcp::validate_tokens(
        var("ADMIN_TOKEN").as_deref(),
        &crate::mcp::parse_tokens(&var("AGENT_TOKENS").unwrap_or_default()),
    )?;
    match std::env::var("BELO_MODE").as_deref() {
        Ok("sim") | Err(_) => Ok(()),
        Ok("real") => Err("BELO_MODE=real todavía no está implementado: usá BELO_MODE=sim".into()),
        Ok(m) => Err(format!("BELO_MODE desconocido: {m} (sim|real)")),
    }
}

pub fn parse_qty(v: &Value) -> Result<u32, String> {
    let n = v.as_i64().ok_or("quantity tiene que ser un entero")?;
    u32::try_from(n)
        .ok()
        .filter(|q| *q > 0)
        .ok_or_else(|| format!("Cantidad inválida: {n}"))
}

/// Lee el precio real de FreeTicket (sin tocar el estado).
pub async fn price(
    http: &reqwest::Client,
    cop_per_usd: i64,
    slug: &str,
    tt_id: &str,
    qty: u32,
) -> Result<Priced, String> {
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
    let total_cop = unit.checked_mul(qty as i64).ok_or("Monto fuera de rango")?;
    Ok(Priced {
        event_name: freeticket::event_name(http, slug).await?,
        event_slug: slug.into(),
        starts_at: date["startsAt"].as_str().unwrap_or("").into(),
        ticket_type: tt["name"].as_str().unwrap_or("").into(),
        quantity: qty,
        total_cop,
        total_cents: cop_to_cents(total_cop, cop_per_usd),
    })
}

/// Slug de FreeTicket: evita path traversal venga del MCP o del chat del panel.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn check_slug(s: &str) -> Result<(), String> {
    if is_slug(s) {
        Ok(())
    } else {
        Err("Slug inválido".into())
    }
}

/// Punto de entrada común (chat del panel o MCP): el precio sale del servidor, después las reglas.
pub async fn propose(
    st: &Store,
    http: &reqwest::Client,
    agent: &str,
    slug: &str,
    tt_id: &str,
    qty: &Value,
    reason: &str,
) -> Result<String, String> {
    check_slug(slug)?;
    let qty = parse_qty(qty)?;
    let rate = st.with(|s| s.cop_per_usd).await?;
    let pr = price(http, rate, slug, tt_id, qty).await?; // sin estado tomado durante la red
    st.with(|s| s.submit(agent, pr, reason.to_string())).await
}

pub async fn status(st: &Store, id: u64) -> Result<Value, String> {
    st.with(|s| s.status(id))
        .await?
        .ok_or_else(|| "No existe esa propuesta".into())
}

pub async fn rules(st: &Store) -> Result<Value, String> {
    st.with(|s| s.rules_json()).await
}

pub async fn search_events(http: &reqwest::Client, q: &str, city: &str) -> Result<Value, String> {
    freeticket::search(http, q, city).await
}

pub async fn availability(http: &reqwest::Client, slug: &str) -> Result<Value, String> {
    check_slug(slug)?;
    freeticket::availability(http, slug).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_rejects_traversal() {
        assert!(is_slug("comedia-bogota_2026"));
        assert!(!is_slug("../admin") && !is_slug("a/b") && !is_slug(""));
    }

    fn state() -> AppState {
        AppState::new(
            policy::Rules {
                budget_cents: 10_000,
                auto_approve_max_cents: 3_000,
                max_tickets: 4,
                paused: false,
            },
            SimWallet::new(15_000),
            4_000,
            "dest".into(),
        )
    }

    fn priced(cents: i64) -> Priced {
        Priced {
            event_name: "Show".into(),
            event_slug: "show".into(),
            starts_at: "2026-12-01T20:00:00".into(),
            ticket_type: "General".into(),
            quantity: 1,
            total_cop: cents * 40,
            total_cents: cents,
        }
    }

    fn priced_tt(cents: i64, n: u32) -> Priced {
        Priced {
            ticket_type: format!("T{n}"),
            ..priced(cents)
        }
    }

    #[test]
    fn auto_waits_for_belo_then_spends_once() {
        let mut s = state();
        let r = s.submit("Grok", priced(2_000), "x".into());
        assert!(r.starts_with("EN ESPERA"), "{r}");
        assert_eq!(s.proposals[0].status, Status::AwaitingBelo);
        assert_eq!(s.proposals[0].agent, "Grok");
        assert_eq!(s.spent_cents, 0); // todavía no se movió nada
        s.confirm(1).unwrap();
        assert_eq!(s.proposals[0].status, Status::Executed);
        assert_eq!(s.spent_cents, 2_000);
        assert_eq!(s.wallet.balance(), 13_000);
        s.sweep();
        assert_eq!(s.spent_cents, 2_000);
        assert!(s.confirm(1).is_err());
    }

    #[test]
    fn approve_reevaluates_when_paused() {
        let mut s = state();
        s.submit("Claude (panel)", priced(5_000), "x".into());
        assert_eq!(s.proposals[0].status, Status::PendingHuman);
        s.rules.paused = true;
        let msg = s.approve(1).unwrap();
        assert_eq!(s.proposals[0].status, Status::Rejected, "{msg}");
        assert!(s.proposals[0].quote_id.is_none());
    }

    #[test]
    fn approve_goes_to_belo_when_still_valid() {
        let mut s = state();
        s.submit("Grok", priced(5_000), "x".into());
        s.approve(1).unwrap();
        assert_eq!(s.proposals[0].status, Status::AwaitingBelo);
        assert!(s.proposals[0].quote_id.is_some());
    }

    #[test]
    fn budget_counts_pending_and_awaiting() {
        let mut s = state();
        for n in 0..3 {
            s.submit("a", priced_tt(3_000, n), "x".into()); // 9.000 esperando belo, spent = 0
        }
        s.submit("b", priced_tt(2_000, 9), "x".into()); // 11.000 > 10.000
        assert_eq!(s.proposals[3].status, Status::PendingHuman);
        assert!(s.proposals[3].why_approval.contains("presupuesto"));
        // lo pendiente también cuenta
        s.submit("b", priced_tt(500, 8), "x".into());
        assert_eq!(s.proposals[4].status, Status::PendingHuman);
    }

    #[test]
    fn expiry_is_lazy() {
        let mut s = state();
        s.submit("a", priced(5_000), "x".into()); // PendingHuman
        s.submit("a", priced_tt(1_000, 7), "x".into()); // AwaitingBelo
        let later = belo::now() + TTL_SECS + 1;
        s.sweep_at(later);
        assert_eq!(s.proposals[0].status, Status::Expired);
        assert_eq!(s.proposals[1].status, Status::Expired);
        assert!(s.approve(1).is_err());
        assert_eq!(s.inflight(None), (0, 0)); // liberan presupuesto
        assert_eq!(s.spent_cents, 0);
    }

    #[test]
    fn duplicate_open_proposal_is_not_created_twice() {
        let mut s = state();
        s.submit("Grok", priced(2_000), "x".into());
        let r = s.submit("Grok", priced(2_000), "retry".into());
        assert!(r.starts_with("YA EXISTE"), "{r}");
        assert_eq!(s.proposals.len(), 1);
        s.submit("Otro", priced(2_000), "x".into()); // otro agente: propuesta propia
        assert_eq!(s.proposals.len(), 2);
    }

    #[test]
    fn open_proposals_are_capped_per_agent() {
        let mut s = state();
        for n in 0..3 {
            s.submit("Grok", priced_tt(5_000, n), "x".into()); // pendientes
        }
        let r = s.submit("Grok", priced_tt(5_000, 9), "x".into());
        assert!(r.starts_with("LÍMITE"), "{r}");
        assert_eq!(s.proposals.len(), 3);
        s.submit("Otro", priced_tt(5_000, 9), "x".into()); // el tope es por agente
        assert_eq!(s.proposals.len(), 4);
        s.reject(1).unwrap(); // al cerrar una, libera lugar
        assert!(!s
            .submit("Grok", priced_tt(5_000, 9), "x".into())
            .starts_with("LÍMITE"));
    }

    #[test]
    fn state_stays_bounded() {
        let mut s = state();
        for n in 0..1_000 {
            s.submit(&format!("a{n}"), priced(0), "x".repeat(300)); // rechazadas
            s.prune();
        }
        s.submit("vivo", priced(5_000), "x".into()); // abierta: nunca se poda
        s.prune();
        assert_eq!(s.proposals.len(), MAX_CLOSED + 1);
        assert!(s.log.len() <= MAX_LOG);
        assert!(s.proposals.iter().any(|p| p.agent == "vivo"));
        assert_eq!(s.proposals[0].id, 901); // se fueron las más viejas
        assert!(serde_json::to_string(&s).unwrap().len() < 300_000);
    }

    #[test]
    fn approval_url_must_be_https() {
        assert_eq!(safe_link(Some("javascript:alert(1)".into())), None);
        assert_eq!(safe_link(Some("http://x".into())), None);
        assert!(safe_link(Some("https://belo.app/a".into())).is_some());
    }

    #[test]
    fn rejects_non_positive_amount_and_qty() {
        let mut s = state();
        let r = s.submit("a", priced(0), "x".into());
        assert!(r.starts_with("RECHAZADA"), "{r}");
        assert_eq!(s.proposals[0].status, Status::Rejected);
        assert!(parse_qty(&json!(0)).is_err());
        assert!(parse_qty(&json!(-1)).is_err());
        assert!(parse_qty(&json!(4_294_967_297u64)).is_err()); // no se trunca a 1
        assert_eq!(parse_qty(&json!(2)).unwrap(), 2);
    }
}
