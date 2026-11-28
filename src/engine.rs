//! Núcleo: estado, propuestas y reglas. Lo llaman por igual el chat del panel y el MCP.
//! Un agente externo solo puede `propose` y consultar; aprobar/rechazar/confirmar/editar reglas es del panel.
//!
//! Nada de red con el estado tomado: cada operación con belo es
//! decidir (lock) → hablar con belo (sin lock) → aplicar el resultado (lock).
use crate::agent::cop;
use crate::belo::{self, cop_to_cents, Quote, QuoteStatus, SimWallet, WalletError, TTL_SECS};
use crate::policy::{self, usd, Decision};
use crate::{freeticket, http, Ctx};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

pub const PANEL_AGENT: &str = "Claude (panel)";
/// Topes para que el estado (un solo valor en Upstash, ~1 MB) no crezca sin límite.
pub const MAX_CLOSED: usize = 100;
pub const MAX_LOG: usize = 200;
/// Cada cuánto se le pregunta a belo por una misma operación.
pub const POLL_SECS: u64 = 5;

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
    /// Pasó las reglas (o la aprobó la persona): se está pidiendo la cotización a belo.
    Quoting,
    AwaitingBelo,
    Executed,
    Rejected,
    Expired,
    /// No sabemos si belo cobró: queda a revisar, reserva el presupuesto y se sigue consultando.
    Review,
}

impl Status {
    /// Reserva presupuesto y saldo.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            Status::PendingHuman | Status::Quoting | Status::AwaitingBelo | Status::Review
        )
    }
    /// Puede haber una operación viva en belo.
    fn at_belo(self) -> bool {
        matches!(
            self,
            Status::Quoting | Status::AwaitingBelo | Status::Review
        )
    }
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
    #[serde(default)]
    pub ticket_type_id: String,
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
    /// Última vez que se le preguntó a belo por esta operación.
    #[serde(default)]
    pub checked_at: u64,
    /// belo confirmó el pago y falta emitir la entrada real en FreeTicket.
    #[serde(default)]
    pub ft_due: bool,
    /// Id de la venta en FreeTicket (entrada real emitida).
    #[serde(default)]
    pub ft_sale: Option<String>,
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
    /// Solo se usa con BELO_MODE=sim.
    pub wallet: SimWallet,
    pub cop_per_usd: i64,
    /// Sale de la config, nunca se persiste.
    #[serde(skip)]
    pub destination: String,
    pub spent_cents: i64,
    /// Lo cobrado en 30 días según belo (última lectura). None = todavía no se pudo leer.
    #[serde(default)]
    pub income_cents: Option<i64>,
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
    pub ticket_type_id: String,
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
            income_cents: None,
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
                fun_pct: 0,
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
        let closed = self
            .proposals
            .iter()
            .filter(|p| !p.status.is_open())
            .count();
        let mut drop = closed.saturating_sub(MAX_CLOSED);
        self.proposals.retain(|p| {
            if drop > 0 && !p.status.is_open() {
                drop -= 1;
                return false;
            }
            true
        });
        let extra = self.log.len().saturating_sub(MAX_LOG);
        self.log.drain(..extra);
    }

    /// (todo lo abierto, solo lo que está en belo), sin contar `except`.
    fn inflight(&self, except: Option<u64>) -> (i64, i64) {
        let sum = |f: fn(Status) -> bool| -> i64 {
            self.proposals
                .iter()
                .filter(|p| f(p.status) && Some(p.id) != except)
                .map(|p| p.total_cents)
                .sum()
        };
        (sum(Status::is_open), sum(Status::at_belo))
    }

    /// `balance` = saldo que informó la billetera (sin descontar lo reservado).
    /// Presupuesto vigente: fijo, o el saldo de entretenimiento si la regla usa % de ingresos.
    pub fn budget(&self) -> i64 {
        policy::budget(&self.rules, self.income_cents)
    }

    fn evaluate(&self, p: &Proposal, balance: i64) -> Decision {
        let (inflight, at_belo) = self.inflight(Some(p.id));
        let rules = policy::Rules {
            budget_cents: self.budget(),
            ..self.rules.clone()
        };
        policy::evaluate(
            &rules,
            self.spent_cents + inflight,
            balance - at_belo,
            p.total_cents,
            p.quantity,
        )
    }

    /// Vencimientos por tiempo, sin consultar a belo.
    pub fn sweep(&mut self) {
        self.sweep_with(belo::now(), &HashMap::new());
    }

    /// Vencimientos y resultados de belo (`seen`: estado por id de cotización) se resuelven al leer.
    pub fn sweep_with(&mut self, now: u64, seen: &HashMap<String, QuoteStatus>) {
        for i in 0..self.proposals.len() {
            let p = self.proposals[i].clone();
            let q = p.quote_id.as_deref().and_then(|q| seen.get(q));
            use Status::{AwaitingBelo as Aw, Quoting as Qt, Review as Rv};
            match (p.status, q) {
                (Aw | Rv | Qt, Some(QuoteStatus::Confirmed(paid))) => self.settle(i, *paid),
                (Aw | Rv | Qt, Some(QuoteStatus::Expired)) => self.expire(i),
                (Aw | Rv | Qt, Some(QuoteStatus::Failed(e))) => {
                    let t = format!(
                        "belo informó que la operación falló ({e}). No se movió plata: {} × {} para {}.",
                        p.quantity, p.ticket_type, p.event_name
                    );
                    self.close(i, Status::Rejected, "error", t)
                }
                // belo no tiene la operación y la cotización ya venció: nunca se podrá aprobar.
                (Aw | Rv | Qt, Some(QuoteStatus::Missing)) if now >= p.expires_at => self.expire(i),
                (Aw | Qt, Some(QuoteStatus::Unknown(e))) => {
                    self.review(i, format!("belo respondió algo que no sabemos leer ({e})"))
                }
                // Nunca se vence por el reloj local mientras belo diga que sigue esperando:
                // solo belo cierra (failed/expired). Si sigue así mucho después, a revisar.
                (Aw, Some(QuoteStatus::AwaitingHuman) | None) if now >= p.expires_at + TTL_SECS => {
                    self.review(
                        i,
                        "belo no cerró la operación mucho después de su vencimiento".into(),
                    )
                }
                // El confirm solo se llama después de guardar el id: sin id, belo nunca recibió el pedido.
                (Qt, _) if p.quote_id.is_none() && now >= p.expires_at + 60 => {
                    let t = format!(
                        "No se llegó a pedir el pago en belo: {} × {} para {}. No se movió plata.",
                        p.quantity, p.ticket_type, p.event_name
                    );
                    self.close(i, Status::Expired, "vencida", t)
                }
                (Qt, None) if now >= p.expires_at + 60 => {
                    self.review(i, "se cortó mientras se pedía el pago en belo".into())
                }
                (Status::PendingHuman, _) if now >= p.expires_at => self.expire(i),
                _ => {}
            }
        }
    }

    /// No se libera la clave exec ni el presupuesto: se sigue consultando a belo hasta saber.
    fn review(&mut self, i: usize, why: String) {
        let p = &self.proposals[i];
        let t = format!(
            "A REVISAR: {} × {} para {} ({}): {why}. Revisá en la app de belo si hay un movimiento; \
             mientras tanto el monto sigue reservado y seguimos consultando.",
            p.quantity,
            p.ticket_type,
            p.event_name,
            usd(p.total_cents)
        );
        self.close(i, Status::Review, "revisar", t);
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

    /// belo confirmó: recién acá la plata cuenta como gastada (una sola vez: la propuesta se cierra).
    /// `paid` = monto que informó belo; si no lo informó, el que se aprobó.
    fn settle(&mut self, i: usize, paid: Option<i64>) {
        let p = self.proposals[i].clone();
        let paid = paid.unwrap_or(p.total_cents);
        self.spent_cents += paid;
        let diff = if paid != p.total_cents {
            format!(
                " OJO: belo informó {} y la compra aprobada era de {}.",
                usd(paid),
                usd(p.total_cents)
            )
        } else {
            String::new()
        };
        let real = freeticket::b2b();
        let order = match &real {
            Some(b) => format!(
                "La entrada se emite en FreeTicket y llega a {}.",
                b.buyer_email
            ),
            None => format!(
                "La orden de FreeTicket es simulada (FT-SIM-{:04}): no se emitió una entrada real.",
                p.id
            ),
        };
        self.proposals[i].ft_due = real.is_some();
        let text = format!(
            "Pagué {} = {} de tu saldo USDC en belo por {} × {} para {} ({}) (tasa {} COP/USD).{diff} \
             Por qué: {}. Confirmación {} en belo. {order} Te quedan {} de presupuesto.",
            cop(p.total_cop), usd(paid), p.quantity, p.ticket_type, p.event_name,
            p.starts_at.replace('T', " ").get(..16).unwrap_or(""),
            self.cop_per_usd, p.reason,
            p.quote_id.as_deref().unwrap_or("?"),
            usd(self.budget() - self.spent_cents),
        );
        self.close(i, Status::Executed, "compra", text);
    }

    pub fn attach_sale(&mut self, id: u64, r: Result<String, String>, qr_err: Option<String>) {
        let Ok(i) = self.idx(id) else { return };
        let agent = self.proposals[i].agent.clone();
        match r {
            Ok(sale) => {
                self.proposals[i].ft_sale = Some(sale.clone());
                match qr_err {
                    None => self.log("compra", &agent, format!("Entrada emitida en FreeTicket (venta {sale}). El QR llega por correo.")),
                    Some(e) => self.log("error", &agent, format!("Entrada emitida en FreeTicket (venta {sale}) pero el correo con el QR no salió ({e}). Reenvialo desde FreeTicket.")),
                }
            }
            Err(e) => self.log(
                "error",
                &agent,
                format!("belo ya cobró la propuesta {id} pero FreeTicket no emitió la entrada ({e}). No se reintenta sola: revisala con el organizador."),
            ),
        }
    }

    fn idx(&self, id: u64) -> Result<usize, String> {
        self.proposals
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| "No existe esa propuesta".into())
    }

    fn find(&self, id: u64, want: Status) -> Result<usize, String> {
        let i = self.idx(id)?;
        let s = self.proposals[i].status;
        if s != want {
            return Err(format!(
                "La propuesta {id} está en estado {s:?}, no en {want:?}"
            ));
        }
        Ok(i)
    }

    /// Lo que hace falta para cotizar en belo (solo si está en Quoting).
    pub fn quote_args(&self, id: u64) -> Result<(i64, String, String), String> {
        let i = self.find(id, Status::Quoting)?;
        Ok((
            self.proposals[i].total_cents,
            self.destination.clone(),
            format!("belo-agent #{id}"),
        ))
    }

    /// Paso 1: la cotización (no debita nada). Se guarda el id ANTES de pedir el pago,
    /// así una caída después del confirm nunca pierde la operación. Err = texto para el agente.
    pub fn attach_preview(
        &mut self,
        id: u64,
        r: Result<Quote, WalletError>,
    ) -> Result<String, String> {
        let Ok(i) = self.find(id, Status::Quoting) else {
            return Err(self.result_text(id));
        };
        match r {
            Ok(q) => {
                let p = &mut self.proposals[i];
                p.quote_id = Some(q.id.clone());
                p.expires_at = q.expires_at;
                Ok(q.id)
            }
            Err(e) => {
                self.close(
                    i,
                    Status::Rejected,
                    "error",
                    format!("No se pudo cotizar en belo: {e}."),
                );
                Err(self.result_text(id))
            }
        }
    }

    /// Paso 2: resultado del pedido de pago. `Ok(link)` = belo espera a la persona.
    pub fn attach_quote(&mut self, id: u64, r: Result<Option<String>, WalletError>) -> String {
        let Ok(i) = self.idx(id) else {
            return self.result_text(id);
        };
        let p = &self.proposals[i];
        if !matches!(p.status, Status::Quoting | Status::Review) || p.quote_id.is_none() {
            return self.result_text(id);
        }
        match r {
            Ok(url) => {
                let p = &mut self.proposals[i];
                p.status = Status::AwaitingBelo;
                // El link lo muestra el panel como <a href>: solo https de belo.
                p.approval_url = url.filter(|u| belo::is_belo_link(u));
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
            // belo dijo que no, claramente: el pago no quedó pedido.
            Err(e) => self.close(
                i,
                Status::Rejected,
                "error",
                format!("belo no aceptó el pedido de pago: {e}."),
            ),
        }
        self.result_text(id)
    }

    /// La persona revisó en belo que no hubo movimiento y cierra a mano algo que quedó a revisar.
    pub fn close_review(&mut self, id: u64) -> Result<String, String> {
        let i = self.find(id, Status::Review)?;
        let p = &self.proposals[i];
        let t = format!(
            "Cerraste a mano {} × {} para {}: revisaste en belo que no hubo movimiento. Se libera el monto reservado.",
            p.quantity, p.ticket_type, p.event_name
        );
        self.close(i, Status::Rejected, "rechazada", t.clone());
        Ok(t)
    }

    /// Texto para el agente según cómo quedó la propuesta.
    pub fn result_text(&self, id: u64) -> String {
        let Ok(i) = self.idx(id) else {
            return "No existe esa propuesta".into();
        };
        let p = &self.proposals[i];
        match p.status {
            Status::AwaitingBelo => format!("EN ESPERA DE BELO (propuesta {id}). Dentro de las reglas; falta que el usuario confirme en belo. Consultá el estado con la propuesta {id}."),
            Status::Quoting => format!("COTIZANDO EN BELO (propuesta {id}). Consultá el estado en unos segundos."),
            Status::PendingHuman => format!("PENDIENTE de aprobación humana (propuesta {id}). Motivo: {}", p.why_approval),
            Status::Executed => format!("COMPRADA (propuesta {id}): {}", p.note),
            Status::Rejected => format!("RECHAZADA (propuesta {id}): {}", p.note),
            Status::Expired => format!("VENCIDA (propuesta {id}): {}", p.note),
            Status::Review => format!("A REVISAR (propuesta {id}): {}", p.note),
        }
    }

    /// Un agente propone. Devuelve el texto para el agente y, si pasó las reglas, el id a cotizar en belo.
    pub fn submit(
        &mut self,
        agent: &str,
        pr: Priced,
        reason: String,
        balance: i64,
    ) -> (String, Option<u64>) {
        let now = belo::now();
        self.sweep_with(now, &HashMap::new());
        // Reintento del agente (timeout, doble llamada): no abre una segunda cotización igual.
        if let Some(d) = self.proposals.iter().find(|p| {
            p.status.is_open()
                && p.agent == agent
                && p.event_slug == pr.event_slug
                && p.ticket_type == pr.ticket_type
                && p.quantity == pr.quantity
        }) {
            return (format!(
                "YA EXISTE la propuesta {} idéntica en estado {:?}: no se creó otra. Consultá su estado.",
                d.id, d.status
            ), None);
        }
        let open = self
            .proposals
            .iter()
            .filter(|p| p.agent == agent && p.status.is_open())
            .count();
        let cap = max_open_per_agent();
        if open >= cap {
            return (format!(
                "LÍMITE: ya tenés {open} propuestas abiertas (máximo {cap}). No se creó otra. \
                 Esperá a que la persona apruebe, rechace o deje vencer alguna (15 min) y consultá con estado_compra."
            ), None);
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
            ticket_type_id: pr.ticket_type_id,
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
            checked_at: 0,
            ft_due: false,
            ft_sale: None,
        };
        let id = p.id;
        let d = self.evaluate(&p, balance);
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
                self.proposals[i].status = Status::Quoting;
                (self.result_text(id), Some(id))
            }
            Decision::NeedsApproval(why) => {
                self.proposals[i].why_approval = why.clone();
                self.log(
                    "pendiente",
                    agent,
                    format!("Quiero comprar {what}. Necesito tu aprobación: {why}"),
                );
                (self.result_text(id), None)
            }
            Decision::Reject(why) => {
                self.close(
                    i,
                    Status::Rejected,
                    "rechazada",
                    format!("No compré {what}: {why}"),
                );
                (
                    format!("RECHAZADA por las reglas del usuario (propuesta {id}): {why}"),
                    None,
                )
            }
        }
    }

    /// (slug, localidad, cantidad) de una propuesta pendiente, para releer el precio antes de aprobar.
    pub fn pending_item(&self, id: u64) -> Result<(String, String, u32), String> {
        let i = self.find(id, Status::PendingHuman)?;
        let p = &self.proposals[i];
        Ok((p.event_slug.clone(), p.ticket_type_id.clone(), p.quantity))
    }

    /// El humano aprobó. `fresh` es el precio releído de FreeTicket con la tasa de ahora:
    /// si cambió, se rechaza. Después se vuelven a evaluar las reglas con el estado de ahora:
    /// pausa, saldo y cantidad son duros; límite y presupuesto son blandos (la aprobación los levanta).
    pub fn approve(
        &mut self,
        id: u64,
        balance: i64,
        fresh: &Priced,
    ) -> Result<(String, Option<u64>), String> {
        self.sweep();
        let i = self.find(id, Status::PendingHuman)?;
        let p = &self.proposals[i];
        if fresh.total_cop != p.total_cop || fresh.total_cents != p.total_cents {
            let t = format!(
                "La aprobaste, pero el precio cambió desde la propuesta: antes {} = {}, ahora {} = {} \
                 (tasa {} COP/USD). No se compró nada; pedile al agente una propuesta nueva.",
                cop(p.total_cop), usd(p.total_cents), cop(fresh.total_cop), usd(fresh.total_cents), self.cop_per_usd
            );
            self.close(i, Status::Rejected, "rechazada", t.clone());
            return Ok((t, None));
        }
        if let Decision::Reject(why) = self.evaluate(&self.proposals[i], balance) {
            let t = format!("La aprobaste, pero ya no se puede comprar: {why}");
            self.close(i, Status::Rejected, "rechazada", t.clone());
            return Ok((t, None));
        }
        self.proposals[i].status = Status::Quoting;
        self.proposals[i].expires_at = belo::now() + TTL_SECS;
        Ok((
            format!("Aprobaste la propuesta {id}: se está cotizando en belo."),
            Some(id),
        ))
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
        self.settle(i, None);
        Ok(self.proposals[i].note.clone())
    }

    /// Cotizaciones a consultar en belo ahora (y se marca la consulta para no repetirla enseguida).
    pub fn to_poll(&mut self, now: u64, every: u64) -> Vec<String> {
        self.proposals
            .iter_mut()
            .filter(|p| {
                matches!(
                    p.status,
                    Status::Quoting | Status::AwaitingBelo | Status::Review
                )
            })
            .filter(|p| now >= p.checked_at + every)
            .filter_map(|p| {
                p.checked_at = now;
                p.quote_id.clone()
            })
            .collect()
    }

    pub fn status_of(&self, id: u64) -> String {
        let s = self.proposals.iter().find(|p| p.id == id).map(|p| p.status);
        serde_json::to_value(s)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    /// Consulta para agentes externos: cada agente solo ve sus propias propuestas.
    pub fn status(&self, id: u64, agent: &str) -> Option<Value> {
        self.proposals
            .iter()
            .find(|p| p.id == id && p.agent == agent)
            .map(|p| {
                json!({
                    "id": p.id, "agent": p.agent, "status": p.status, "note": p.note,
                    "total_usd": usd(p.total_cents), "expires_at": p.expires_at,
                    "approval_url": p.approval_url,
                })
            })
    }

    pub fn rules_json(&self) -> Value {
        json!({
            "budget": usd(self.budget()),
            "fixed_budget": usd(self.rules.budget_cents),
            "fun_pct": self.rules.fun_pct,
            "income_30d": self.income_cents.map(usd),
            "cop_per_usd": self.cop_per_usd,
            "spent": usd(self.spent_cents),
            "auto_approve_max": usd(self.rules.auto_approve_max_cents),
            "max_tickets": self.rules.max_tickets,
            "paused": self.rules.paused,
        })
    }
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
        Ok("real") => {
            crate::belo_real::check_key()?;
            match var("BELO_DESTINATION") {
                None => {
                    Err("BELO_MODE=real necesita BELO_DESTINATION (el belotag que cobra)".into())
                }
                Some(d) if d.starts_with("sim-") => {
                    Err("BELO_DESTINATION sigue siendo el simulado".into())
                }
                Some(_) => Ok(()),
            }
        }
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
        ticket_type_id: tt_id.into(),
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

/// Le pregunta a belo por las operaciones vivas y aplica lo que contestó (sin estado tomado durante la red).
pub async fn refresh(c: &Ctx) {
    let now = belo::now();
    let every = if c.wallet.is_sim() { 0 } else { POLL_SECS };
    let ids = c
        .store
        .with(|s| s.to_poll(now, every))
        .await
        .unwrap_or_default();
    let mut seen = HashMap::new();
    for q in ids {
        if let Ok(st) = c.wallet.status(&c.store, &q).await {
            seen.insert(q, st);
        }
    }
    let _ = c.store.with(|s| s.sweep_with(now, &seen)).await;
    if let Some(b) = freeticket::b2b() {
        issue_tickets(c, http(), &b).await;
    }
}

/// Pagos confirmados por belo → entrada real en FreeTicket. Se intenta UNA sola vez por propuesta
/// (se baja `ft_due` antes de llamar y hay clave exec): nunca se emite dos veces la misma compra.
/// Si falla, la plata ya salió: queda escrito para resolverlo a mano, sin reintentos automáticos.
async fn issue_tickets(c: &Ctx, http: &reqwest::Client, b2b: &freeticket::B2b) {
    let due: Vec<(u64, String, u32, String)> = c
        .store
        .with(|s| {
            s.proposals
                .iter_mut()
                .filter(|p| p.ft_due)
                .map(|p| {
                    p.ft_due = false;
                    let tx = p.quote_id.clone().unwrap_or_default();
                    (p.id, p.ticket_type_id.clone(), p.quantity, tx)
                })
                .collect()
        })
        .await
        .unwrap_or_default();
    for (id, tt, qty, tx) in due {
        if !c
            .store
            .claim_exec(&format!("ft-sale:{id}"))
            .await
            .unwrap_or(false)
        {
            continue;
        }
        let notes = format!("Pagado con belo (transacción {tx}) por belo-agent, propuesta {id}");
        let idem = format!("belo-agent-{id}-{tx}");
        let r = freeticket::issue_sale(http, b2b, &tt, qty, &notes, &idem).await;
        let qr = match &r {
            Ok(sale) => freeticket::send_qr(http, b2b, sale).await.err(),
            Err(_) => None,
        };
        let _ = c.store.with(|s| s.attach_sale(id, r, qr)).await;
    }
}

/// Relee lo cobrado en 30 días (solo si la regla lo usa). Si belo no responde, queda la última lectura;
/// sin ninguna lectura, `policy::budget` usa el presupuesto fijo.
pub async fn refresh_income(c: &Ctx) {
    if c.store.with(|s| s.rules.fun_pct).await.unwrap_or(0) == 0 {
        return;
    }
    if let Ok(i) = c.wallet.income_30d().await {
        let _ = c.store.with(|s| s.income_cents = Some(i)).await;
    }
}

/// Cotiza en belo una propuesta que quedó en Quoting. Una sola vez por propuesta (clave exec).
pub async fn quote_step(c: &Ctx, id: u64) -> Result<String, String> {
    if !c.store.claim_exec(&format!("quote:{id}")).await? {
        return Ok(format!("La propuesta {id} ya se está cotizando en belo."));
    }
    let (cents, dest, memo) = c.store.with(|s| s.quote_args(id)).await??;
    let pv = c.wallet.preview(&c.store, cents, &dest, &memo).await;
    let qid = match c.store.with(|s| s.attach_preview(id, pv)).await? {
        Ok(q) => q,
        Err(text) => return Ok(text),
    };
    let r = c.wallet.confirm(&qid).await;
    c.store.with(|s| s.attach_quote(id, r)).await
}

/// Punto de entrada común (chat del panel o MCP): el precio sale del servidor, después las reglas.
pub async fn propose(
    c: &Ctx,
    agent: &str,
    slug: &str,
    tt_id: &str,
    qty: &Value,
    reason: &str,
) -> Result<String, String> {
    check_slug(slug)?;
    let qty = parse_qty(qty)?;
    refresh(c).await;
    refresh_income(c).await;
    let rate = c.store.with(|s| s.cop_per_usd).await?;
    let pr = price(http(), rate, slug, tt_id, qty).await?;
    let bal = c
        .wallet
        .balance(&c.store)
        .await
        .map_err(|e| e.to_string())?;
    let (text, quote) = c
        .store
        .with(|s| s.submit(agent, pr, reason.to_string(), bal))
        .await?;
    match quote {
        Some(id) => quote_step(c, id).await,
        None => Ok(text),
    }
}

/// Aprobación del panel: relee precio y tasa, re-evalúa las reglas y recién ahí cotiza en belo.
pub async fn approve(c: &Ctx, id: u64) -> Result<String, String> {
    refresh(c).await;
    refresh_income(c).await;
    let (slug, tt, qty) = c.store.with(|s| s.pending_item(id)).await??;
    let rate = c.store.with(|s| s.cop_per_usd).await?;
    let fresh = price(http(), rate, &slug, &tt, qty).await.map_err(|e| {
        format!("No se pudo releer el precio en FreeTicket ({e}); la propuesta sigue pendiente.")
    })?;
    let bal = c
        .wallet
        .balance(&c.store)
        .await
        .map_err(|e| e.to_string())?;
    let (text, quote) = c.store.with(|s| s.approve(id, bal, &fresh)).await??;
    match quote {
        Some(id) => quote_step(c, id).await,
        None => Ok(text),
    }
}

pub async fn status(c: &Ctx, id: u64, agent: &str) -> Result<Value, String> {
    refresh(c).await;
    c.store
        .with(|s| s.status(id, agent))
        .await?
        .ok_or_else(|| "No existe esa propuesta".into())
}

pub async fn rules(c: &Ctx) -> Result<Value, String> {
    c.store.with(|s| s.rules_json()).await
}

/// Solo lectura: saldos, rendimiento, alcancías y cobros, para armar perfil y plan de ahorro.
pub async fn finances(c: &Ctx) -> Result<Value, String> {
    c.wallet
        .finances(&c.store)
        .await
        .map_err(|e| format!("belo no respondió: {e}"))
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
    use crate::belo::{AnyWallet, BeloWallet, FakeBelo};
    use crate::store::Store;
    use std::sync::Arc;

    #[test]
    fn slug_rejects_traversal() {
        assert!(is_slug("comedia-bogota_2026"));
        assert!(!is_slug("../admin") && !is_slug("a/b") && !is_slug(""));
    }

    fn state() -> AppState {
        AppState::new(
            policy::Rules {
                fun_pct: 0,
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
            ticket_type_id: "tt".into(),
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

    const BAL: i64 = 15_000;

    /// Cotización simulada en el mismo estado (lo que hace `quote_step` sin red).
    fn quote_now(s: &mut AppState, q: Option<u64>, text: String) -> String {
        match q {
            Some(id) => {
                let (cents, dest, memo) = s.quote_args(id).unwrap();
                let r = s
                    .wallet
                    .quote(cents, &dest, &memo)
                    .map_err(WalletError::Rejected);
                if let Err(t) = s.attach_preview(id, r) {
                    return t;
                }
                s.attach_quote(id, Ok(None))
            }
            None => text,
        }
    }

    fn submit(s: &mut AppState, agent: &str, pr: Priced) -> String {
        let (text, q) = s.submit(agent, pr, "x".into(), BAL);
        quote_now(s, q, text)
    }

    fn approve(s: &mut AppState, id: u64, fresh: Priced) -> String {
        let (text, q) = s.approve(id, BAL, &fresh).unwrap();
        quote_now(s, q, text)
    }

    #[test]
    fn auto_waits_for_belo_then_spends_once() {
        let mut s = state();
        let r = submit(&mut s, "Grok", priced(2_000));
        assert!(r.starts_with("EN ESPERA"), "{r}");
        assert_eq!(s.proposals[0].status, Status::AwaitingBelo);
        assert_eq!(s.proposals[0].agent, "Grok");
        assert_eq!(s.spent_cents, 0); // todavía no se movió nada
        s.confirm(1).unwrap();
        assert_eq!(s.proposals[0].status, Status::Executed);
        assert_eq!(s.spent_cents, 2_000);
        assert_eq!(s.wallet.balance(), 13_000);
        let seen = HashMap::from([(
            s.proposals[0].quote_id.clone().unwrap(),
            QuoteStatus::Confirmed(None),
        )]);
        s.sweep_with(belo::now(), &seen);
        assert_eq!(
            s.spent_cents, 2_000,
            "un Confirmed repetido no suma dos veces"
        );
        assert!(s.confirm(1).is_err());
    }

    #[test]
    fn approve_reevaluates_when_paused() {
        let mut s = state();
        submit(&mut s, PANEL_AGENT, priced(5_000));
        assert_eq!(s.proposals[0].status, Status::PendingHuman);
        s.rules.paused = true;
        let msg = approve(&mut s, 1, priced(5_000));
        assert_eq!(s.proposals[0].status, Status::Rejected, "{msg}");
        assert!(s.proposals[0].quote_id.is_none());
    }

    #[test]
    fn approve_goes_to_belo_when_still_valid() {
        let mut s = state();
        submit(&mut s, "Grok", priced(5_000));
        approve(&mut s, 1, priced(5_000));
        assert_eq!(s.proposals[0].status, Status::AwaitingBelo);
        assert!(s.proposals[0].quote_id.is_some());
    }

    #[test]
    fn approve_rejects_if_price_or_rate_changed() {
        let mut s = state();
        submit(&mut s, "Grok", priced(5_000));
        let mut fresh = priced(5_000);
        fresh.total_cop += 1_000; // subió en FreeTicket
        let msg = approve(&mut s, 1, fresh);
        assert_eq!(s.proposals[0].status, Status::Rejected);
        assert!(
            msg.contains("precio cambió")
                && msg.contains("200.000 COP")
                && msg.contains("201.000 COP"),
            "{msg}"
        );
        // misma plata en COP, otra tasa → otros centavos
        submit(&mut s, "Grok", priced_tt(5_000, 2));
        let fresh = Priced {
            total_cents: 5_100,
            ..priced_tt(5_000, 2)
        };
        approve(&mut s, 2, fresh);
        assert_eq!(s.proposals[1].status, Status::Rejected);
        assert!(s.proposals[1].quote_id.is_none());
    }

    #[test]
    fn budget_counts_pending_and_awaiting() {
        let mut s = state();
        for n in 0..3 {
            submit(&mut s, "a", priced_tt(3_000, n)); // 9.000 esperando belo, spent = 0
        }
        submit(&mut s, "b", priced_tt(2_000, 9)); // 11.000 > 10.000
        assert_eq!(s.proposals[3].status, Status::PendingHuman);
        assert!(s.proposals[3].why_approval.contains("presupuesto"));
        // lo pendiente también cuenta
        submit(&mut s, "b", priced_tt(500, 8));
        assert_eq!(s.proposals[4].status, Status::PendingHuman);
    }

    #[test]
    fn expiry_is_lazy() {
        let mut s = state();
        submit(&mut s, "a", priced(5_000)); // PendingHuman
        submit(&mut s, "a", priced_tt(1_000, 7)); // AwaitingBelo
        let q = s.proposals[1].quote_id.clone().unwrap();
        let later = belo::now() + TTL_SECS + 1;
        s.sweep_with(
            later,
            &HashMap::from([(q.clone(), QuoteStatus::AwaitingHuman)]),
        );
        assert_eq!(s.proposals[0].status, Status::Expired);
        // el reloj local nunca cierra algo que belo todavía puede cobrar: solo belo lo vence
        assert_eq!(s.proposals[1].status, Status::AwaitingBelo);
        s.sweep_with(later, &HashMap::from([(q, QuoteStatus::Expired)]));
        assert_eq!(s.proposals[1].status, Status::Expired);
        assert!(s.approve(1, BAL, &priced(5_000)).is_err());
        assert_eq!(s.inflight(None), (0, 0)); // liberan presupuesto
        assert_eq!(s.spent_cents, 0);
    }

    #[test]
    fn settling_never_expires_and_unknown_goes_to_review() {
        let mut s = state();
        submit(&mut s, "a", priced(1_000));
        submit(&mut s, "b", priced(1_000));
        let q1 = s.proposals[0].quote_id.clone().unwrap();
        let q2 = s.proposals[1].quote_id.clone().unwrap();
        let later = belo::now() + TTL_SECS + 1;
        s.sweep_with(
            later,
            &HashMap::from([
                (q1.clone(), QuoteStatus::Settling),
                (q2.clone(), QuoteStatus::Unknown("x".into())),
            ]),
        );
        assert_eq!(
            s.proposals[0].status,
            Status::AwaitingBelo,
            "la plata se está moviendo"
        );
        assert_eq!(s.proposals[1].status, Status::Review);
        assert!(s.proposals[1].note.contains("A REVISAR"));
        assert_eq!(
            s.inflight(None).0,
            2_000,
            "lo que está a revisar sigue reservado"
        );
        // a revisar se sigue consultando; si belo confirma, cuenta una vez
        assert!(s.to_poll(later, 0).contains(&q2));
        s.sweep_with(later, &HashMap::from([(q2, QuoteStatus::Confirmed(None))]));
        assert_eq!(s.proposals[1].status, Status::Executed);
        assert_eq!(s.spent_cents, 1_000);
        // belo dice failed: rechazada, sin gasto
        s.sweep_with(
            later,
            &HashMap::from([(q1, QuoteStatus::Failed("rechazada".into()))]),
        );
        assert_eq!(s.proposals[0].status, Status::Rejected);
        assert_eq!(s.spent_cents, 1_000);
    }

    #[test]
    fn lost_contact_with_belo_goes_to_review_not_rejected() {
        let mut s = state();
        submit(&mut s, "a", priced(1_000));
        let much_later = belo::now() + 2 * TTL_SECS + 1;
        s.sweep_with(much_later, &HashMap::new());
        assert_eq!(s.proposals[0].status, Status::Review);
        // se cortó antes de guardar el id: belo nunca recibió el pedido de pago → vencida, sin plata
        s.submit("b", priced_tt(1_000, 3), "x".into(), BAL);
        assert_eq!(s.proposals[1].status, Status::Quoting);
        s.sweep_with(much_later + TTL_SECS + 61, &HashMap::new());
        assert_eq!(s.proposals[1].status, Status::Expired);
        // se cortó después de guardar el id (el confirm pudo llegar): a revisar, y se sigue consultando
        let (_, q) = s.submit("c", priced_tt(1_000, 4), "x".into(), BAL);
        let id = q.unwrap();
        s.attach_preview(
            id,
            Ok(Quote {
                id: "Q-1".into(),
                approval_url: None,
                expires_at: 0,
            }),
        )
        .unwrap();
        s.sweep_with(much_later, &HashMap::new());
        assert_eq!(s.proposals[2].status, Status::Review);
        assert!(s.to_poll(much_later + 100, 0).contains(&"Q-1".to_string()));
        // la persona revisó en belo y no hubo cobro: lo cierra a mano y se libera el monto
        assert!(s.close_review(id).unwrap().contains("no hubo movimiento"));
        assert_eq!(s.proposals[2].status, Status::Rejected);
        assert_eq!(
            s.inflight(None).0,
            1_000,
            "queda solo la primera, a revisar"
        );
    }

    #[test]
    fn settle_counts_what_belo_reports_and_status_is_per_agent() {
        let mut s = state();
        submit(&mut s, "Grok", priced(1_000));
        let q = s.proposals[0].quote_id.clone().unwrap();
        s.sweep_with(
            belo::now(),
            &HashMap::from([(q, QuoteStatus::Confirmed(Some(1_050)))]),
        );
        assert_eq!(s.spent_cents, 1_050);
        assert!(s.proposals[0].note.contains("OJO"));
        assert!(s.proposals[0]
            .note
            .contains("no se emitió una entrada real"));
        assert!(s.status(1, "Grok").is_some());
        assert!(
            s.status(1, "Otro").is_none(),
            "un agente no ve propuestas de otro"
        );
    }

    #[test]
    fn duplicate_open_proposal_is_not_created_twice() {
        let mut s = state();
        submit(&mut s, "Grok", priced(2_000));
        let r = submit(&mut s, "Grok", priced(2_000));
        assert!(r.starts_with("YA EXISTE"), "{r}");
        assert_eq!(s.proposals.len(), 1);
        submit(&mut s, "Otro", priced(2_000)); // otro agente: propuesta propia
        assert_eq!(s.proposals.len(), 2);
    }

    #[test]
    fn open_proposals_are_capped_per_agent() {
        let mut s = state();
        for n in 0..3 {
            submit(&mut s, "Grok", priced_tt(5_000, n)); // pendientes
        }
        let r = submit(&mut s, "Grok", priced_tt(5_000, 9));
        assert!(r.starts_with("LÍMITE"), "{r}");
        assert_eq!(s.proposals.len(), 3);
        submit(&mut s, "Otro", priced_tt(5_000, 9)); // el tope es por agente
        assert_eq!(s.proposals.len(), 4);
        s.reject(1).unwrap(); // al cerrar una, libera lugar
        assert!(!submit(&mut s, "Grok", priced_tt(5_000, 9)).starts_with("LÍMITE"));
    }

    #[test]
    fn state_stays_bounded() {
        let mut s = state();
        for n in 0..1_000 {
            s.submit(&format!("a{n}"), priced(0), "x".repeat(300), BAL); // rechazadas
            s.prune();
        }
        submit(&mut s, "vivo", priced(5_000)); // abierta: nunca se poda
        s.prune();
        assert_eq!(s.proposals.len(), MAX_CLOSED + 1);
        assert!(s.log.len() <= MAX_LOG);
        assert!(s.proposals.iter().any(|p| p.agent == "vivo"));
        assert_eq!(s.proposals[0].id, 901); // se fueron las más viejas
        assert!(serde_json::to_string(&s).unwrap().len() < 300_000);
    }

    #[test]
    fn rejects_non_positive_amount_and_qty() {
        let mut s = state();
        let r = submit(&mut s, "a", priced(0));
        assert!(r.starts_with("RECHAZADA"), "{r}");
        assert_eq!(s.proposals[0].status, Status::Rejected);
        assert!(parse_qty(&json!(0)).is_err());
        assert!(parse_qty(&json!(-1)).is_err());
        assert!(parse_qty(&json!(4_294_967_297u64)).is_err()); // no se trunca a 1
        assert_eq!(parse_qty(&json!(2)).unwrap(), 2);
    }

    /// De punta a punta contra el belo falso: cotiza, la persona aprueba en belo, se gasta una vez.
    #[tokio::test]
    async fn paid_purchase_issues_one_real_ticket_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static HITS: AtomicUsize = AtomicUsize::new(0);
        static RESENDS: AtomicUsize = AtomicUsize::new(0);
        let app = axum::Router::new()
            .route(
                "/api/v1/sales",
                axum::routing::post(
                    |h: axum::http::HeaderMap, b: axum::Json<Value>| async move {
                        HITS.fetch_add(1, SeqCst);
                        assert_eq!(h["authorization"], "Bearer ft_test");
                        assert_eq!(b["comp"], false);
                        assert_eq!(b["items"][0]["ticketTypeId"], "tt");
                        assert!(h.contains_key("idempotency-key"));
                        axum::Json(json!({"data": {"id": "sale-42"}}))
                    },
                ),
            )
            .route(
                "/api/v1/sales/sale-42/tickets",
                axum::routing::get(|| async {
                    axum::Json(json!({"data": [{"ticketCode": "QR1"}]}))
                }),
            )
            .route(
                "/api/v1/tickets/QR1/resend",
                axum::routing::post(|| async {
                    RESENDS.fetch_add(1, SeqCst);
                    axum::Json(json!({"data": {"ok": true}}))
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let b2b = freeticket::B2b {
            base,
            key: "ft_test".into(),
            workspace: None,
            buyer_name: "Ana".into(),
            buyer_email: "ana@example.com".into(),
        };
        let c = Ctx {
            store: Arc::new(Store::mem(state())),
            wallet: Arc::new(AnyWallet::Sim),
            admin_token: None,
            agents: Arc::new(vec![]),
            on_vercel: false,
        };
        c.store
            .with(|s| {
                s.submit("Grok", priced(2_000), "x".into(), 15_000);
                s.proposals[0].ft_due = true; // belo confirmó el pago
            })
            .await
            .unwrap();
        // CI fuerza un proxy inexistente para cortar la red; el FreeTicket falso es local
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        issue_tickets(&c, &http, &b2b).await;
        issue_tickets(&c, &http, &b2b).await; // refrescos repetidos no emiten otra
        assert_eq!(HITS.load(SeqCst), 1);
        assert_eq!(RESENDS.load(SeqCst), 1); // un solo correo con todos los QR
        let sale = c
            .store
            .with(|s| s.proposals[0].ft_sale.clone())
            .await
            .unwrap();
        assert_eq!(sale.as_deref(), Some("sale-42"));
    }

    #[tokio::test]
    async fn end_to_end_with_fake_belo() {
        let mut st = state();
        st.rules.auto_approve_max_cents = 5_000;
        let c = Ctx {
            store: Arc::new(Store::mem(st)),
            wallet: Arc::new(AnyWallet::Fake(BeloWallet::new(
                FakeBelo::with_usdc("150.00"),
                "USDC",
                "BELOTAG",
            ))),
            admin_token: None,
            agents: Arc::new(vec![]),
            on_vercel: false,
        };
        let bal = c.wallet.balance(&c.store).await.unwrap();
        let (_, q) = c
            .store
            .with(|s| s.submit("Grok", priced(2_000), "x".into(), bal))
            .await
            .unwrap();
        let r = quote_step(&c, q.unwrap()).await.unwrap();
        assert!(r.starts_with("EN ESPERA"), "{r}");
        // un segundo intento de cotizar la misma propuesta no abre otra operación en belo
        assert!(quote_step(&c, 1)
            .await
            .unwrap()
            .contains("ya se está cotizando"));
        let (qid, url) = c
            .store
            .with(|s| {
                (
                    s.proposals[0].quote_id.clone().unwrap(),
                    s.proposals[0].approval_url.clone(),
                )
            })
            .await
            .unwrap();
        assert!(url.unwrap().starts_with("https://"));
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        f.api.set(&qid, "success", Some("approved"));
        refresh(&c).await;
        let (status, spent) = c
            .store
            .with(|s| (s.proposals[0].status, s.spent_cents))
            .await
            .unwrap();
        assert_eq!((status, spent), (Status::Executed, 2_000));
        // belo sin permiso «Operar»: se rechaza con el motivo y sin gasto
        f.api
            .s
            .lock()
            .unwrap()
            .fail
            .insert("belo_preview_transfer".into(), WalletError::NoPermission);
        let (_, q) = c
            .store
            .with(|s| s.submit("Grok", priced_tt(1_000, 5), "x".into(), bal))
            .await
            .unwrap();
        let r = quote_step(&c, q.unwrap()).await.unwrap();
        assert!(r.starts_with("RECHAZADA") && r.contains("Operar"), "{r}");
        // el pedido de pago llega a belo y justo falla guardar el resultado: el id ya estaba
        // guardado desde la cotización, así que el cobro posterior se registra igual
        let (_, q) = c
            .store
            .with(|s| s.submit("Claude", priced_tt(1_000, 6), "x".into(), bal))
            .await
            .unwrap();
        let id = q.unwrap();
        c.store.claim_exec(&format!("quote:{id}")).await.unwrap();
        let (cents, dest, memo) = c.store.with(|s| s.quote_args(id)).await.unwrap().unwrap();
        let pv = c.wallet.preview(&c.store, cents, &dest, &memo).await;
        let qid = c
            .store
            .with(|s| s.attach_preview(id, pv))
            .await
            .unwrap()
            .unwrap();
        c.wallet.confirm(&qid).await.unwrap(); // belo ya espera a la persona
                                               // (no se llama attach_quote: simula que se cayó el store)
        f.api.set(&qid, "success", Some("approved"));
        refresh(&c).await;
        let st = c
            .store
            .with(|s| (s.status_of(id), s.spent_cents))
            .await
            .unwrap();
        assert_eq!(st, ("executed".to_string(), 3_000));
        assert_eq!(c.store.with(|s| s.spent_cents).await.unwrap(), 3_000);
    }
}
