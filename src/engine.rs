//! Núcleo: estado, propuestas y reglas. Lo llaman por igual el chat del panel y el MCP.
//! Un agente externo solo puede `propose` y consultar; aprobar/rechazar/confirmar/editar reglas es del panel.
//!
//! Nada de red con el estado tomado: cada operación con belo es
//! decidir (lock) → hablar con belo (sin lock) → aplicar el resultado (lock).
use crate::agent::cop;
use crate::belo::{
    self, cents_to_dec, cop_to_cents, dec_to_cents, norm_currency, show_currency, Quote,
    QuoteStatus, SimWallet, SwapQuote, WalletError, ARS, TTL_SECS,
};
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

/// Qué propone el agente. El estado viejo (sin `kind`) son todo entradas.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Entrada,
    /// Pesos ↔ dólares digitales: la misma plata cambiando de forma, no consume el presupuesto.
    Conversion,
}

/// Cuánto puede empeorar lo que se recibe, frente a lo que vio la persona, sin pedir aprobación de nuevo.
pub const SWAP_MARGIN_BPS: i128 = 100; // 1 %

/// ¿Lo que se recibe ahora es peor que `seen` por más del margen?
fn worse(seen: i64, now: i64) -> bool {
    (now as i128) * 10_000 < (seen as i128) * (10_000 - SWAP_MARGIN_BPS)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Proposal {
    pub id: u64,
    #[serde(default)]
    pub kind: Kind,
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
    /// Conversión: monedas de belo (ARGt = pesos), monto que sale (centavos de `swap_from`) y lo que
    /// vio la persona: cuánto recibe (centavos de `swap_to`), tasa y comisión. `total_cents` queda en 0.
    #[serde(default)]
    pub swap_from: String,
    #[serde(default)]
    pub swap_to: String,
    #[serde(default)]
    pub swap_cents: i64,
    #[serde(default)]
    pub swap_get_cents: i64,
    #[serde(default)]
    pub swap_rate: String,
    #[serde(default)]
    pub swap_fee: String,
    /// Los mismos montos como string decimal, tal cual los muestra el panel (`swap_get` es aproximado).
    #[serde(default)]
    pub swap_amount: String,
    #[serde(default)]
    pub swap_get: String,
    /// Sube con cada cambio de cotización: la aprobación del panel va atada a la versión que vio la persona.
    #[serde(default)]
    pub version: u64,
}

impl Proposal {
    /// Guarda la cotización vigente de una conversión (y sube la versión).
    fn set_quote(&mut self, sq: &SwapQuote) {
        self.swap_get_cents = sq.get_cents;
        self.swap_get = cents_to_dec(sq.get_cents);
        self.swap_rate = sq.rate.clone();
        self.swap_fee = sq.fee.clone();
        self.expires_at = sq.expires_at;
        self.version += 1;
    }
    /// Qué es, para los mensajes.
    fn what(&self) -> String {
        match self.kind {
            Kind::Entrada => format!(
                "{} × {} para {}",
                self.quantity, self.ticket_type, self.event_name
            ),
            Kind::Conversion => format!(
                "convertir {} {} a {}",
                cents_to_dec(self.swap_cents),
                show_currency(&self.swap_from),
                show_currency(&self.swap_to)
            ),
        }
    }
    fn money(&self) -> String {
        match self.kind {
            Kind::Entrada => usd(self.total_cents),
            Kind::Conversion => format!(
                "{} {}",
                cents_to_dec(self.swap_cents),
                show_currency(&self.swap_from)
            ),
        }
    }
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
                        "belo informó que la operación falló ({e}). No se movió plata: {}.",
                        p.what()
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
                        "No se llegó a pedir el pago en belo: {}. No se movió plata.",
                        p.what()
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
            "A REVISAR: {} ({}): {why}. Revisá en la app de belo si hay un movimiento; \
             mientras tanto el monto sigue reservado y seguimos consultando.",
            p.what(),
            p.money()
        );
        self.close(i, Status::Review, "revisar", t);
    }

    fn expire(&mut self, i: usize) {
        let p = &self.proposals[i];
        let t = format!("Venció sin confirmarse: {}. No se movió plata.", p.what());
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
        if p.kind == Kind::Conversion {
            // No se suma al gasto: es la misma plata en otra moneda.
            let t = format!(
                "Convertí {} {} a {} (≈ {} {}, tasa {}, comisión {}). Por qué: {}. Confirmación {} en belo.",
                cents_to_dec(p.swap_cents), show_currency(&p.swap_from), show_currency(&p.swap_to),
                cents_to_dec(p.swap_get_cents), show_currency(&p.swap_to), p.swap_rate, p.swap_fee,
                p.reason, p.quote_id.as_deref().unwrap_or("?")
            );
            return self.close(i, Status::Executed, "conversion", t);
        }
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
                    "{} ({}): esperando tu confirmación en belo.",
                    p.what(),
                    p.money()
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
            "Cerraste a mano {}: revisaste en belo que no hubo movimiento. Se libera el monto reservado.",
            p.what()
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
            Status::Executed if p.kind == Kind::Conversion => format!("CONVERTIDA (propuesta {id}): {}", p.note),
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
            kind: Kind::Entrada,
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
            swap_from: String::new(),
            swap_to: String::new(),
            swap_cents: 0,
            swap_get_cents: 0,
            swap_rate: String::new(),
            swap_fee: String::new(),
            swap_amount: String::new(),
            swap_get: String::new(),
            version: 0,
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

    /// Un agente propone una conversión. SIEMPRE queda pendiente de la persona (nunca la aprueban las
    /// reglas, sea chica o no) y no toca el presupuesto de entretenimiento; la pausa la rechaza.
    pub fn submit_swap(
        &mut self,
        agent: &str,
        (from, to, cents): (&str, &str, i64),
        sq: &SwapQuote,
        reason: String,
    ) -> String {
        let now = belo::now();
        self.sweep_with(now, &HashMap::new());
        // Una sola conversión abierta por agente: no se llena el tope de propuestas con montos casi iguales.
        if let Some(d) = self
            .proposals
            .iter()
            .find(|p| p.status.is_open() && p.agent == agent && p.kind == Kind::Conversion)
        {
            return format!(
                "YA TENÉS la conversión {} abierta en estado {:?}: no se creó otra. Esperá a que la persona la resuelva y consultá con estado_compra.",
                d.id, d.status
            );
        }
        let open = self
            .proposals
            .iter()
            .filter(|p| p.agent == agent && p.status.is_open())
            .count();
        let cap = max_open_per_agent();
        if open >= cap {
            return format!("LÍMITE: ya tenés {open} propuestas abiertas (máximo {cap}). No se creó otra. Consultá con estado_compra.");
        }
        self.next_id += 1;
        let id = self.next_id;
        let i = self.proposals.len();
        self.proposals.push(Proposal {
            id,
            kind: Kind::Conversion,
            agent: agent.into(),
            status: Status::PendingHuman,
            event_name: String::new(),
            event_slug: String::new(),
            starts_at: String::new(),
            ticket_type: String::new(),
            ticket_type_id: String::new(),
            quantity: 0,
            total_cop: 0,
            total_cents: 0,
            reason,
            why_approval: String::new(),
            note: String::new(),
            created_at: now,
            expires_at: sq.expires_at,
            quote_id: None,
            approval_url: None,
            checked_at: 0,
            ft_due: false,
            ft_sale: None,
            swap_from: from.into(),
            swap_to: to.into(),
            swap_cents: cents,
            swap_get_cents: 0,
            swap_rate: String::new(),
            swap_fee: String::new(),
            swap_amount: cents_to_dec(cents),
            swap_get: String::new(),
            version: 0,
        });
        self.proposals[i].set_quote(sq);
        let what = self.proposals[i].what();
        if self.rules.paused {
            self.close(
                i,
                Status::Rejected,
                "rechazada",
                format!("No hice la conversión ({what}): el agente está pausado."),
            );
            return format!(
                "RECHAZADA por las reglas del usuario (propuesta {id}): el agente está pausado."
            );
        }
        let why = format!(
            "Convertir plata siempre lo aprueba una persona: {what}, recibís ≈ {} {} (tasa {}, comisión {}).",
            cents_to_dec(sq.get_cents), show_currency(to), sq.rate, sq.fee
        );
        self.proposals[i].why_approval = why.clone();
        self.log(
            "pendiente",
            agent,
            format!("Quiero {what}. Necesito tu aprobación: {why}"),
        );
        self.result_text(id)
    }

    pub fn is_swap(&self, id: u64) -> bool {
        self.proposals
            .iter()
            .any(|p| p.id == id && p.kind == Kind::Conversion)
    }

    /// El humano aprobó la conversión: la pausa es dura. Devuelve el id a ejecutar.
    pub fn approve_swap(
        &mut self,
        id: u64,
        version: Option<u64>,
    ) -> Result<(String, Option<u64>), String> {
        self.sweep();
        let i = self.find(id, Status::PendingHuman)?;
        if version != Some(self.proposals[i].version) {
            return Err("La cotización cambió desde que la viste: mirá la nueva y aprobá de nuevo. No se convirtió nada.".into());
        }
        if self.rules.paused {
            let t = "La aprobaste, pero el agente está pausado: no se convirtió nada.".to_string();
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

    /// (de, a, monto) de una conversión que se está cotizando.
    pub fn swap_args(&self, id: u64) -> Result<(String, String, i64), String> {
        let p = &self.proposals[self.find(id, Status::Quoting)?];
        Ok((p.swap_from.clone(), p.swap_to.clone(), p.swap_cents))
    }

    /// Cotización nueva tras aprobar. Si lo que se recibe empeoró más del margen, NO se confirma: vuelve a
    /// pendiente con lo nuevo para que la persona decida (Err con `true`). Si no, se guarda el id (Ok).
    pub fn attach_swap_preview(
        &mut self,
        id: u64,
        sq: &SwapQuote,
    ) -> Result<String, (String, bool)> {
        let Ok(i) = self.find(id, Status::Quoting) else {
            return Err((self.result_text(id), false));
        };
        if self.rules.paused {
            let t = "El agente se pausó mientras se cotizaba: no se convirtió nada.".to_string();
            self.close(i, Status::Rejected, "rechazada", t);
            return Err((self.result_text(id), false));
        }
        let p = &mut self.proposals[i];
        if worse(p.swap_get_cents, sq.get_cents) {
            let to = show_currency(&p.swap_to).to_string();
            let why = format!(
                "La cotización empeoró: antes recibías ≈ {} {to} (tasa {}), ahora ≈ {} {to} (tasa {}). No convertí nada: aprobá de nuevo si te sirve.",
                cents_to_dec(p.swap_get_cents), p.swap_rate, cents_to_dec(sq.get_cents), sq.rate
            );
            p.set_quote(sq);
            p.status = Status::PendingHuman;
            p.why_approval = why.clone();
            let agent = p.agent.clone();
            self.log("pendiente", &agent, why);
            return Err((self.result_text(id), true));
        }
        // Lo que se confirma es esta cotización: panel y nota usan estos valores.
        p.set_quote(sq);
        p.quote_id = Some(sq.id.clone());
        Ok(sq.id.clone())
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
        let t = format!("Rechazaste: {}. No se movió plata.", p.what());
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
                let mut v = json!({
                    "id": p.id, "agent": p.agent, "status": p.status, "note": p.note,
                    "total_usd": usd(p.total_cents), "expires_at": p.expires_at,
                    "approval_url": p.approval_url,
                });
                if p.kind == Kind::Conversion {
                    v["total_usd"] = Value::Null; // no gasta presupuesto
                    v["tipo"] = "conversion".into();
                    v["de"] = show_currency(&p.swap_from).into();
                    v["a"] = show_currency(&p.swap_to).into();
                    v["sale"] = cents_to_dec(p.swap_cents).into();
                    v["recibe_aprox"] = cents_to_dec(p.swap_get_cents).into();
                    v["tasa"] = p.swap_rate.clone().into();
                }
                v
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

/// `de`, `a`, `monto` del MCP → (moneda de belo de, moneda de belo a, centavos de `de`).
/// Solo pesos ↔ USDC/USDT: nunca pesos↔pesos ni dólar↔dólar.
pub fn swap_args(a: &Value) -> Result<(&'static str, &'static str, i64), String> {
    let cur = |k: &str| {
        a[k].as_str()
            .and_then(norm_currency)
            .ok_or_else(|| format!("{k} tiene que ser ARS, USDC o USDT"))
    };
    let (from, to) = (cur("de")?, cur("a")?);
    if (from == ARS) == (to == ARS) {
        return Err("La conversión es entre ARS y USDC/USDT (en un sentido o en el otro)".into());
    }
    let cents = money_arg(a, "monto", None)?;
    if cents == 0 {
        return Err("monto tiene que ser mayor a 0".into());
    }
    Ok((from, to, cents))
}

/// Tope por propuesta, en dólares: `SWAP_MAX_USD` (500 por defecto).
fn swap_cap_cents() -> i64 {
    std::env::var("SWAP_MAX_USD")
        .ok()
        .and_then(|v| dec_to_cents(&v, false))
        .filter(|c| *c > 0)
        .unwrap_or(50_000)
}

/// Solo cotiza (no debita nada): cuánto sale, cuánto recibe, tasa, comisión, vencimiento y débitos.
pub async fn quote_swap(c: &Ctx, a: &Value) -> Result<Value, String> {
    let (from, to, cents) = swap_args(a)?;
    let q = c
        .wallet
        .swap_preview(&c.store, from, to, cents, false)
        .await
        .map_err(|e| e.to_string())?;
    let debits: Vec<Value> = q
        .debits
        .iter()
        .map(|(m, c)| json!({"moneda": show_currency(m), "monto": cents_to_dec(*c)}))
        .collect();
    Ok(json!({
        "de": show_currency(from), "a": show_currency(to),
        "sale": cents_to_dec(q.pay_cents), "recibe": cents_to_dec(q.get_cents),
        "tasa": q.rate, "comision": q.fee, "vence": belo::iso_utc(q.expires_at), "debits": debits,
        "nota": "Solo cotización: no se movió plata. Lo que recibís es aproximado (se trunca hacia abajo a 2 decimales). Para convertir usá proponer_conversion: la persona aprueba en el panel y después en la app de belo.",
    }))
}

/// El agente propone una conversión: se cotiza (lo que ve la persona) y queda pendiente de su aprobación.
pub async fn propose_swap(c: &Ctx, agent: &str, a: &Value, reason: &str) -> Result<String, String> {
    let (from, to, cents) = swap_args(a)?;
    refresh(c).await;
    if let Some(bal) = c
        .wallet
        .balance_of(&c.store, from)
        .await
        .map_err(|e| e.to_string())?
    {
        if cents > bal {
            return Err(format!(
                "Saldo insuficiente en {}: querés convertir {} y hay {}.",
                show_currency(from),
                cents_to_dec(cents),
                cents_to_dec(bal)
            ));
        }
    }
    let sq = c
        .wallet
        .swap_preview(&c.store, from, to, cents, false)
        .await
        .map_err(|e| e.to_string())?;
    // Tope por propuesta, en dólares: lo que se recibe si se pagan pesos, lo que se paga si se pagan dólares.
    let usd_eq = if from == ARS {
        sq.get_cents
    } else {
        sq.pay_cents
    };
    if usd_eq > swap_cap_cents() {
        return Err(format!(
            "LÍMITE: la conversión pasa el tope de {} por propuesta. Probá con menos.",
            usd(swap_cap_cents())
        ));
    }
    c.store
        .with(|s| s.submit_swap(agent, (from, to, cents), &sq, reason.to_string()))
        .await
}

/// Aprobada la conversión: se cotiza de nuevo y recién ahí se confirma, una sola vez por propuesta
/// (clave exec). Si lo que se recibe empeoró más del margen frente a lo que vio la persona, no se confirma.
async fn swap_step(c: &Ctx, id: u64) -> Result<String, String> {
    let key = format!("swap:{id}");
    if !c.store.claim_exec(&key).await? {
        return Ok(format!("La propuesta {id} ya se está ejecutando en belo."));
    }
    let (from, to, cents) = c.store.with(|s| s.swap_args(id)).await??;
    let sq = match c
        .wallet
        .swap_preview(&c.store, &from, &to, cents, true)
        .await
    {
        Ok(q) => q,
        Err(e) => {
            let r = c.store.with(|s| s.attach_preview(id, Err(e))).await?;
            return Ok(r.unwrap_or_else(|t| t));
        }
    };
    if let Err((text, again)) = c.store.with(|s| s.attach_swap_preview(id, &sq)).await? {
        if again {
            c.store.release_exec(&key).await; // no se confirmó nada: se puede aprobar de nuevo
        }
        return Ok(text);
    }
    let r = c.wallet.swap_confirm(&sq.id).await;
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
/// `version`: la cotización que vio la persona (solo conversiones; las entradas se releen por precio).
pub async fn approve(c: &Ctx, id: u64, version: Option<u64>) -> Result<String, String> {
    refresh(c).await;
    refresh_income(c).await;
    if c.store.with(|s| s.is_swap(id)).await? {
        return match c.store.with(|s| s.approve_swap(id, version)).await?? {
            (_, Some(id)) => swap_step(c, id).await,
            (text, None) => Ok(text),
        };
    }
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

const DAY: u64 = 86_400;

fn err_belo(e: impl std::fmt::Display) -> String {
    format!("belo no respondió: {e}")
}

/// Entero opcional en [lo, hi]; ausente → `def`. Un float o un string es error.
fn int_arg(a: &Value, k: &str, def: Option<u64>, lo: u64, hi: u64) -> Result<u64, String> {
    let bad = || format!("{k} tiene que ser un entero entre {lo} y {hi}");
    match &a[k] {
        Value::Null => def.ok_or_else(bad),
        v => v.as_u64().filter(|n| (lo..=hi).contains(n)).ok_or_else(bad),
    }
}

/// Monto string decimal → centavos exactos (más de 2 decimales con valor es error).
fn money_arg(a: &Value, k: &str, def: Option<&str>) -> Result<i64, String> {
    let raw = a[k].as_str().or(def);
    let raw = raw.ok_or_else(|| format!("falta {k} (string decimal, ej. \"1500.00\")"))?;
    dec_to_cents(raw, true).ok_or_else(|| {
        format!("{k} inválido: usá un string decimal positivo con hasta 2 decimales")
    })
}

fn regularity(blocks: &[i64]) -> &'static str {
    let sum: i128 = blocks.iter().map(|b| *b as i128).sum();
    if sum == 0 {
        return "sin_historial";
    }
    let spread = (blocks.iter().max().unwrap() - blocks.iter().min().unwrap()) as i128;
    // diferencia < 30 % del promedio (sum/n), sin dividir
    if spread * 100 * (blocks.len() as i128) < 30 * sum {
        "estable"
    } else {
        "irregular"
    }
}

/// Solo lectura: cobros por bloque de 30 días (del más viejo al más nuevo), promedio y regularidad.
pub async fn collections(c: &Ctx, a: &Value) -> Result<Value, String> {
    let months = int_arg(a, "meses", Some(3), 1, 6)?;
    let blocks = c.wallet.income_blocks(months).await.map_err(err_belo)?;
    let at = belo::now();
    let list: Vec<Value> = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let k = months - i as u64; // el bloque más viejo es el n.º `months` hacia atrás
            json!({"desde": belo::iso_utc(at - k * 30 * DAY), "hasta": belo::iso_utc(at - (k - 1) * 30 * DAY),
                   "cobrado": cents_to_dec(*b)})
        })
        .collect();
    let avg = blocks.iter().sum::<i64>() / months as i64;
    Ok(
        json!({"moneda": c.wallet.currency(), "meses": list, "promedio": cents_to_dec(avg),
              "regularidad": regularity(&blocks)}),
    )
}

/// Reparto sugerido, en centavos. Redondea para abajo; si no entra, recorta entretenimiento, ahorro y
/// emergencia (en ese orden) y devuelve el faltante que ni así se cubre (fijos + impuestos > base).
fn split_budget(blocks: &[i64], fijos: i64, imp: u64, pcts: [u64; 3]) -> Value {
    let avg = blocks.iter().sum::<i64>() / blocks.len().max(1) as i64;
    let last = blocks.last().copied().unwrap_or(0);
    let base = last.min(avg);
    let pct = |p: u64| (base as i128 * p as i128 / 100) as i64;
    let impuestos = pct(imp);
    let [mut em, mut ah, mut ent] = pcts.map(pct);
    let mut over = (fijos + impuestos + em + ah + ent - base).max(0);
    let cut = over > 0;
    for x in [&mut ent, &mut ah, &mut em] {
        let t = over.min(*x);
        *x -= t;
        over -= t;
    }
    let alerta = if over > 0 {
        Some(format!("Los gastos fijos más los impuestos superan la base prudente: faltan {}. Entretenimiento sugerido 0.", cents_to_dec(over)))
    } else if cut {
        Some("Los porcentajes no entran con los gastos fijos: se recortó entretenimiento, ahorro y emergencia, en ese orden.".to_string())
    } else if base == 0 {
        Some("Sin cobros en el período: no hay base para repartir.".to_string())
    } else {
        None
    };
    let sobra = (base - fijos - impuestos - em - ah - ent).max(0);
    let sug = if base > 0 {
        ent as i128 * 100 / base as i128
    } else {
        0
    };
    json!({
        "base": {"cobrado_30d": cents_to_dec(last), "promedio_3m": cents_to_dec(avg), "base_prudente": cents_to_dec(base)},
        "reparto": {"impuestos": cents_to_dec(impuestos), "fijos": cents_to_dec(fijos), "emergencia": cents_to_dec(em),
                    "ahorro": cents_to_dec(ah), "entretenimiento": cents_to_dec(ent)},
        "sobra": cents_to_dec(sobra),
        "faltante": (over > 0).then(|| cents_to_dec(over)),
        "alerta": alerta,
        "entretenimiento_pct_sugerido": sug as i64,
        "nota": "Solo una sugerencia, todo redondeado para abajo. El % de entretenimiento (fun_pct) lo guarda la persona en el panel.",
    })
}

/// Solo lectura: base prudente = min(cobrado 30 días, promedio de 3 meses) y reparto sugerido.
pub async fn budget(c: &Ctx, a: &Value) -> Result<Value, String> {
    let fijos = money_arg(a, "fijos", None)?;
    let imp = int_arg(a, "impuestos_pct", None, 0, 60)?;
    let pcts = [
        int_arg(a, "emergencia_pct", Some(15), 0, 100)?,
        int_arg(a, "ahorro_pct", Some(10), 0, 100)?,
        int_arg(a, "entretenimiento_pct", Some(5), 0, 100)?,
    ];
    if imp + pcts.iter().sum::<u64>() > 100 {
        return Err("Los porcentajes suman más de 100".into());
    }
    let blocks = c.wallet.income_blocks(3).await.map_err(err_belo)?;
    let mut r = split_budget(&blocks, fijos, imp, pcts);
    r["moneda"] = c.wallet.currency().into();
    Ok(r)
}

/// Saldo tras `meses` con aporte a fin de mes. Todo entero: factor con 9 decimales, redondeo hacia abajo.
fn grow(ya: i64, aporte: i64, meses: u64, monthly: i128) -> i128 {
    (0..meses).fold(ya as i128, |b, _| {
        b * (1_000_000_000 + monthly) / 1_000_000_000 + aporte as i128
    })
}

/// `bps`: tasa anual en centésimas de % (4.50 % = 450). None = sin rendimiento.
fn simulate(
    meta: i64,
    ya: i64,
    meses: Option<u64>,
    aporte: Option<i64>,
    bps: Option<i64>,
) -> Value {
    let m = bps.unwrap_or(0) as i128 * 100_000 / 12; // bps / 10000 / 12, con escala 1e9
    let reach = |ap: i64, n: u64| grow(ya, ap, n, m) >= meta as i128;
    let (meses, aporte) = match (meses, aporte) {
        (Some(n), _) => {
            // aporte mínimo que llega a la meta: la búsqueda binaria vale porque el saldo crece con el aporte
            let (mut lo, mut hi) = (0i64, meta);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if reach(mid, n) {
                    hi = mid
                } else {
                    lo = mid + 1
                }
            }
            (Some(n), lo)
        }
        // ponytail: tope de 100 años; más allá se dice que no llega.
        (None, ap) => {
            let ap = ap.unwrap_or(0);
            let n = if ya >= meta {
                Some(0)
            } else {
                (1..=1_200).find(|n| reach(ap, *n))
            };
            (n, ap)
        }
    };
    let fin = meses.map(|n| grow(ya, aporte, n, m));
    let interes = fin
        .zip(meses)
        .map(|(f, n)| f - ya as i128 - aporte as i128 * n as i128);
    json!({
        "estimado": true,
        "monto_meta": cents_to_dec(meta), "ya_tengo": cents_to_dec(ya),
        "meses": meses, "aporte_mensual": cents_to_dec(aporte),
        "saldo_final_estimado": fin.map(|f| cents_to_dec(f as i64)),
        "tasa_anual_pct": bps.map(cents_to_dec),
        "interes_estimado": bps.and(interes).map(|i| cents_to_dec(i as i64)),
        "nota": match (bps, meses) {
            (_, None) => "Con ese aporte no se llega a la meta en 100 años. Estimado.",
            (None, _) => "Estimado, sin intereses: sin rendimiento informado por belo.",
            _ => "Estimado con la tasa de hoy, aporte a fin de mes, interés compuesto mensual y redondeo hacia abajo. La tasa puede cambiar.",
        },
    })
}

/// Solo lectura: cuánto aportar por mes (o en cuántos meses) para llegar a una meta, con interés estimado.
pub async fn goal(c: &Ctx, a: &Value) -> Result<Value, String> {
    let meta = money_arg(a, "monto_meta", None)?;
    if meta == 0 {
        return Err("monto_meta tiene que ser mayor a 0".into());
    }
    let ya = money_arg(a, "ya_tengo", Some("0"))?;
    let meses = (!a["meses"].is_null())
        .then(|| int_arg(a, "meses", None, 1, 120))
        .transpose()?;
    let aporte = (!a["aporte_mensual"].is_null())
        .then(|| money_arg(a, "aporte_mensual", None))
        .transpose()?;
    match (meses, aporte) {
        (Some(_), Some(_)) | (None, None) => {
            return Err("Pasá meses o aporte_mensual, uno solo".into())
        }
        (None, Some(0)) => return Err("aporte_mensual tiene que ser mayor a 0".into()),
        _ => {}
    }
    let bps = c
        .wallet
        .yield_rate()
        .await
        .map_err(err_belo)?
        .and_then(|r| dec_to_cents(&r, false))
        .filter(|b| *b <= 100_000); // más de 1000 % anual no es una tasa, es un dato mal leído
    let mut r = simulate(meta, ya, meses, aporte, bps);
    r["moneda"] = c.wallet.currency().into();
    Ok(r)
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

    fn fake_ctx(rate: Option<&str>) -> Ctx {
        let f = FakeBelo::with_usdc("150.00");
        f.s.lock().unwrap().rate = rate.map(Into::into);
        Ctx {
            store: Arc::new(Store::mem(state())),
            wallet: Arc::new(AnyWallet::Fake(BeloWallet::new(f, "USDC", "BELOTAG"))),
            admin_token: None,
            agents: Arc::new(vec![]),
            on_vercel: false,
        }
    }

    fn sim_ctx() -> Ctx {
        Ctx {
            wallet: Arc::new(AnyWallet::Sim),
            ..fake_ctx(None)
        }
    }

    fn calls(c: &Ctx) -> usize {
        match &*c.wallet {
            AnyWallet::Fake(f) => f.api.s.lock().unwrap().calls.len(),
            _ => 0,
        }
    }

    #[test]
    fn budget_rounds_down_and_reports_the_missing_amount() {
        // base 100.01: 15 % = 15.0015 → 15.00 (nunca para arriba)
        let r = split_budget(&[10_001; 3], 0, 0, [15, 10, 5]);
        assert_eq!(r["reparto"]["emergencia"], "15.00");
        assert_eq!(r["reparto"]["ahorro"], "10.00");
        assert_eq!(r["reparto"]["entretenimiento"], "5.00");
        // base prudente = el menor entre el último mes y el promedio
        let r = split_budget(&[0, 0, 30_000], 0, 20, [15, 10, 5]);
        assert_eq!(r["base"]["base_prudente"], "100.00");
        // sobra: 300 - 100 fijos - 60 imp - 45 - 30 - 15 = 50
        let r = split_budget(&[30_000; 3], 10_000, 20, [15, 10, 5]);
        assert_eq!(r["reparto"]["impuestos"], "60.00");
        assert_eq!(r["sobra"], "50.00");
        assert!(r["alerta"].is_null() && r["faltante"].is_null());
        // déficit: fijos + impuestos > base → faltante, entretenimiento 0
        let r = split_budget(&[30_000; 3], 25_000, 20, [15, 10, 5]);
        assert_eq!(r["faltante"], "10.00");
        assert_eq!(r["reparto"]["entretenimiento"], "0.00");
        assert_eq!(r["entretenimiento_pct_sugerido"], 0);
        assert!(r["alerta"].as_str().unwrap().contains("superan"));
        // fijos + impuestos entran pero con los porcentajes no: se recorta entretenimiento primero
        let r = split_budget(&[30_000; 3], 18_000, 20, [15, 10, 5]);
        assert!(r["faltante"].is_null() && r["alerta"].is_string());
        assert_eq!(r["reparto"]["entretenimiento"], "0.00");
        assert_eq!(r["reparto"]["ahorro"], "15.00");
    }

    #[test]
    fn goal_months_vs_contribution_and_missing_rate() {
        // sin tasa, por plazo: 1200 en 12 meses = 100/mes exacto, interés null
        let r = simulate(120_000, 0, Some(12), None, None);
        assert_eq!(r["aporte_mensual"], "100.00");
        assert!(r["interes_estimado"].is_null() && r["tasa_anual_pct"].is_null());
        assert!(r["nota"]
            .as_str()
            .unwrap()
            .contains("sin rendimiento informado por belo"));
        // 1000 en 7 meses: 142.857… → se redondea para arriba para llegar
        let r = simulate(100_000, 0, Some(7), None, None);
        assert_eq!(r["aporte_mensual"], "142.86");
        // por aporte: 1000 con 300/mes → 4 meses
        let r = simulate(100_000, 0, None, Some(30_000), None);
        assert_eq!(r["meses"], 4);
        // tasa 12 % anual (1 % mensual): 100/mes durante 2 meses = 201.00, interés 1.00
        let r = simulate(20_100, 0, None, Some(10_000), Some(1_200));
        assert_eq!(r["meses"], 2);
        assert_eq!(r["interes_estimado"], "1.00");
        assert_eq!(r["estimado"], true);
        // ya alcanzada: 0 meses; con 0.01 por mes y sin tasa nunca llega: meses null
        assert_eq!(simulate(100, 100, None, Some(1), None)["meses"], 0);
        assert!(simulate(100_000, 0, None, Some(1), None)["meses"].is_null());
    }

    #[tokio::test]
    async fn advisory_tools_with_fake_belo() {
        let c = fake_ctx(Some("4.50"));
        // 400 hace 1 día y 100.50 hace 35: bloques del más viejo al más nuevo
        let r = collections(&c, &json!({"meses": 3})).await.unwrap();
        let cobrado: Vec<&str> = r["meses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["cobrado"].as_str().unwrap())
            .collect();
        assert_eq!(cobrado, ["0.00", "100.50", "400.00"]);
        assert_eq!(r["promedio"], "166.83");
        assert_eq!(r["regularidad"], "irregular");
        // presupuesto: base = min(400.00, 166.83)
        let r = budget(&c, &json!({"fijos": "50.00", "impuestos_pct": 10}))
            .await
            .unwrap();
        assert_eq!(r["base"]["base_prudente"], "166.83");
        assert_eq!(r["reparto"]["impuestos"], "16.68");
        // meta con tasa informada: interés estimado como string y aporte menor que sin tasa
        let r = goal(&c, &json!({"monto_meta": "1200.00", "meses": 12}))
            .await
            .unwrap();
        assert!(r["interes_estimado"].is_string() && r["tasa_anual_pct"] == "4.50");
        assert!(dec_to_cents(r["aporte_mensual"].as_str().unwrap(), true).unwrap() < 10_000);
        // sin tasa: interés null y nota
        let r = goal(
            &fake_ctx(None),
            &json!({"monto_meta": "1200.00", "meses": 12}),
        )
        .await
        .unwrap();
        assert!(r["interes_estimado"].is_null());
        assert!(r["nota"].as_str().unwrap().contains("sin rendimiento"));
    }

    #[tokio::test]
    async fn advisory_tools_reject_bad_input_without_touching_belo() {
        let c = fake_ctx(Some("4.50"));
        let c = &c;
        let b = |v: Value| async move { budget(c, &v).await };
        let g = |v: Value| async move { goal(c, &v).await };
        for e in [
            collections(c, &json!({"meses": 7})).await,
            collections(c, &json!({"meses": "3"})).await,
            b(json!({"fijos": "12.345", "impuestos_pct": 10})).await,
            b(json!({"fijos": "-5", "impuestos_pct": 10})).await,
            b(json!({"fijos": "10.00"})).await,
            b(json!({"fijos": "10.00", "impuestos_pct": 61})).await,
            b(json!({"fijos": "10.00", "impuestos_pct": 10.5})).await,
            b(json!({"fijos": "10.00", "impuestos_pct": 60, "ahorro_pct": 50})).await,
            g(json!({"monto_meta": "100.00"})).await,
            g(json!({"monto_meta": "100.00", "meses": 6, "aporte_mensual": "10.00"})).await,
            g(json!({"monto_meta": "100.00", "meses": 121})).await,
            g(json!({"monto_meta": "0.00", "meses": 6})).await,
            g(json!({"monto_meta": 100, "meses": 6})).await,
            g(json!({"monto_meta": "100.00", "aporte_mensual": "0.00"})).await,
        ] {
            assert!(e.is_err(), "{e:?}");
        }
        assert_eq!(calls(c), 0);
    }

    fn n_calls(c: &Ctx, tool: &str) -> usize {
        match &*c.wallet {
            AnyWallet::Fake(f) => f
                .api
                .s
                .lock()
                .unwrap()
                .calls
                .iter()
                .filter(|t| *t == tool)
                .count(),
            _ => 0,
        }
    }

    fn conv(de: &str, a: &str, monto: &str) -> Value {
        json!({"de": de, "a": a, "monto": monto})
    }

    #[tokio::test]
    async fn quote_swap_never_confirms_and_rejects_bad_pairs() {
        let c = fake_ctx(None);
        let r = quote_swap(&c, &conv("ARS", "USDC", "5000.00"))
            .await
            .unwrap();
        assert_eq!(
            (r["sale"].as_str(), r["recibe"].as_str()),
            (Some("5000.00"), Some("5.00"))
        );
        assert_eq!(r["debits"][0]["moneda"], "ARS");
        let r = quote_swap(&c, &conv("usdt", "ars", "2.00")).await.unwrap();
        assert_eq!(r["recibe"], "2000.00");
        assert_eq!(n_calls(&c, "belo_preview_swap"), 2);
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
        assert!(c.store.with(|s| s.proposals.is_empty()).await.unwrap());
        for a in [
            conv("ARS", "ARS", "1.00"),
            conv("USDC", "USDT", "1.00"),
            conv("ARS", "BTC", "1.00"),
            conv("ARS", "USDC", "0.00"),
            conv("ARS", "USDC", "1.005"),
            json!({"de": "ARS", "a": "USDC", "monto": 5}),
        ] {
            assert!(quote_swap(&c, &a).await.is_err(), "{a}");
        }
        assert_eq!(
            n_calls(&c, "belo_preview_swap"),
            2,
            "lo inválido no llega a belo"
        );
    }

    #[tokio::test]
    async fn swap_proposal_is_always_human_even_if_tiny_and_never_spends_budget() {
        let c = fake_ctx(None);
        c.store
            .with(|s| s.rules.auto_approve_max_cents = 1_000_000)
            .await
            .unwrap();
        let r = propose_swap(&c, "Grok", &conv("ARS", "USDC", "1000.00"), "ahorro")
            .await
            .unwrap();
        assert!(r.starts_with("PENDIENTE"), "{r}");
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
        let again = propose_swap(&c, "Grok", &conv("ARS", "USDC", "1000.00"), "ahorro")
            .await
            .unwrap();
        assert!(again.starts_with("YA TENÉS"), "{again}");
        let (st, total, inflight) = c
            .store
            .with(|s| {
                (
                    s.proposals[0].status,
                    s.proposals[0].total_cents,
                    s.inflight(None),
                )
            })
            .await
            .unwrap();
        assert_eq!((st, total, inflight), (Status::PendingHuman, 0, (0, 0)));
        // la pausa la rechaza
        c.store.with(|s| s.rules.paused = true).await.unwrap();
        let r = propose_swap(&c, "Otro", &conv("USDC", "ARS", "1.00"), "x")
            .await
            .unwrap();
        assert!(r.starts_with("RECHAZADA"), "{r}");
        // y pausar después de proponer también frena la aprobación
        c.store.with(|s| s.reject(2).ok()).await.unwrap();
        let r = super::approve(&c, 1, Some(1)).await.unwrap();
        assert!(r.contains("pausado"), "{r}");
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
    }

    #[tokio::test]
    async fn approving_a_swap_requotes_and_confirms_once() {
        let c = fake_ctx(None);
        propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
            .await
            .unwrap();
        let r = super::approve(&c, 1, Some(1)).await.unwrap();
        assert!(r.starts_with("EN ESPERA"), "{r}");
        // una segunda aprobación (doble clic) y refrescos no confirman otra vez
        assert!(super::approve(&c, 1, Some(1)).await.is_err());
        assert!(swap_step(&c, 1)
            .await
            .unwrap()
            .contains("ya se está ejecutando"));
        refresh(&c).await;
        refresh(&c).await;
        assert_eq!(
            n_calls(&c, "belo_preview_swap"),
            2,
            "una al proponer y otra al aprobar"
        );
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 1);
        let qid = c
            .store
            .with(|s| s.proposals[0].quote_id.clone().unwrap())
            .await
            .unwrap();
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        f.api.set(&qid, "success", Some("approved"));
        c.store
            .with(|s| s.proposals[0].checked_at = 0) // pasaron más de 5 s
            .await
            .unwrap();
        refresh(&c).await;
        refresh(&c).await;
        let (st, spent) = c
            .store
            .with(|s| (s.proposals[0].status, s.spent_cents))
            .await
            .unwrap();
        assert_eq!((st, spent), (Status::Executed, 0), "convertir no es gastar");
        assert!(c
            .store
            .with(|s| s.proposals[0].note.clone())
            .await
            .unwrap()
            .contains("Convertí 5000.00 ARS a USDC"));
    }

    #[tokio::test]
    async fn worse_requote_beyond_margin_asks_again_without_confirming() {
        let c = fake_ctx(None);
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        propose_swap(&c, "Grok", &conv("ARS", "USDC", "500.00"), "x")
            .await
            .unwrap(); // recibe 0.50 USDC
        let seen = c
            .store
            .with(|s| s.proposals[0].swap_get_cents)
            .await
            .unwrap();
        assert_eq!(seen, 50);
        // un centavo menos de 0.50 ya es más del 1 %: no se confirma y vuelve a pedir aprobación
        f.api.s.lock().unwrap().swap_get = Some("0.49".into());
        let r = super::approve(&c, 1, Some(1)).await.unwrap();
        assert!(r.starts_with("PENDIENTE") && r.contains("empeoró"), "{r}");
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
        assert_eq!(
            c.store
                .with(|s| s.proposals[0].swap_get_cents)
                .await
                .unwrap(),
            49
        );
        // otra pestaña o un reintento con la versión vieja: 409, no confirma lo que no vio
        let e = super::approve(&c, 1, Some(1)).await.unwrap_err();
        assert!(e.contains("cotización cambió"), "{e}");
        assert!(super::approve(&c, 1, None).await.is_err());
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
        // la nueva cotización es la que vio ahora: aprobar de nuevo con la versión nueva sí confirma
        let r = super::approve(&c, 1, Some(2)).await.unwrap();
        assert!(r.starts_with("EN ESPERA"), "{r}");
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 1);
    }

    #[test]
    fn swap_margin_is_one_percent() {
        assert!(!worse(10_000, 9_900) && worse(10_000, 9_899));
        assert!(!worse(10_000, 12_000));
    }

    #[test]
    fn old_state_without_kind_still_deserializes() {
        let mut s = state();
        submit(&mut s, "Grok", priced(2_000));
        let mut v = serde_json::to_value(&s).unwrap();
        let p = v["proposals"][0].as_object_mut().unwrap();
        for k in [
            "kind",
            "swap_from",
            "swap_to",
            "swap_cents",
            "swap_get_cents",
            "swap_rate",
            "swap_fee",
        ] {
            p.remove(k);
        }
        let back: AppState = serde_json::from_value(v).unwrap();
        assert_eq!(back.proposals[0].kind, Kind::Entrada);
        assert_eq!(back.proposals[0].swap_cents, 0);
        assert!(back.proposals[0].what().contains("× General"));
    }

    #[tokio::test]
    async fn confirmed_requote_values_reach_the_note_and_the_card() {
        let c = fake_ctx(None);
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
            .await
            .unwrap(); // vio 5.00
        f.api.s.lock().unwrap().swap_get = Some("5.10".into()); // mejoró
        super::approve(&c, 1, Some(1)).await.unwrap();
        let (get, shown) = c
            .store
            .with(|s| {
                (
                    s.proposals[0].swap_get_cents,
                    s.proposals[0].swap_get.clone(),
                )
            })
            .await
            .unwrap();
        assert_eq!((get, shown.as_str()), (510, "5.10"));
        let qid = c
            .store
            .with(|s| s.proposals[0].quote_id.clone().unwrap())
            .await
            .unwrap();
        f.api.set(&qid, "success", Some("approved"));
        refresh(&c).await;
        let note = c.store.with(|s| s.proposals[0].note.clone()).await.unwrap();
        assert!(note.contains("≈ 5.10 USDC"), "{note}");
    }

    #[tokio::test]
    async fn incomplete_swap_quotes_fail_closed() {
        for k in ["debits", "expiresAt", "fee", "exchangeRate", "credits"] {
            let c = fake_ctx(None);
            let AnyWallet::Fake(f) = &*c.wallet else {
                unreachable!()
            };
            f.api.s.lock().unwrap().swap_drop = Some(k.into());
            let e = quote_swap(&c, &conv("ARS", "USDC", "5000.00"))
                .await
                .unwrap_err();
            assert!(e.contains("no se confirmó"), "{k}: {e}");
            assert!(
                propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
                    .await
                    .is_err()
            );
            assert!(c.store.with(|s| s.proposals.is_empty()).await.unwrap());
        }
    }

    #[tokio::test]
    async fn received_amount_is_truncated_not_rejected() {
        let c = fake_ctx(None);
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        f.api.s.lock().unwrap().swap_get = Some("5.129999".into());
        let r = quote_swap(&c, &conv("ARS", "USDC", "5000.00"))
            .await
            .unwrap();
        assert_eq!(r["recibe"], "5.12");
        assert!(r["nota"].as_str().unwrap().contains("aproximado"));
    }

    #[tokio::test]
    async fn swap_has_amount_cap_balance_check_and_one_open_per_agent() {
        let c = fake_ctx(None);
        // tope: 600000 ARS = 600 USD > 500
        let e = propose_swap(&c, "Grok", &conv("ARS", "USDC", "600000.00"), "x")
            .await
            .unwrap_err();
        assert!(e.starts_with("LÍMITE"), "{e}");
        // saldo: el falso tiene 150 USDC
        let e = propose_swap(&c, "Grok", &conv("USDC", "ARS", "200.00"), "x")
            .await
            .unwrap_err();
        assert!(e.contains("Saldo insuficiente en USDC"), "{e}");
        assert!(c.store.with(|s| s.proposals.is_empty()).await.unwrap());
        // una sola abierta por agente, aunque el monto cambie por un centavo
        propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
            .await
            .unwrap();
        let r = propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.01"), "x")
            .await
            .unwrap();
        assert!(r.starts_with("YA TENÉS"), "{r}");
        assert_eq!(c.store.with(|s| s.proposals.len()).await.unwrap(), 1);
    }

    #[test]
    fn pause_between_approval_and_confirm_stops_the_swap() {
        let mut s = state();
        let sq = belo::fixed_swap("Q".into(), ARS, 500_000, 1_200);
        s.submit_swap("Grok", (ARS, "USDC", 500_000), &sq, "x".into());
        s.approve_swap(1, Some(1)).unwrap();
        s.rules.paused = true; // la persona pausa mientras se cotiza
        let (text, again) = s.attach_swap_preview(1, &sq).unwrap_err();
        assert!(text.starts_with("RECHAZADA") && !again, "{text}");
        assert!(s.proposals[0].quote_id.is_none());
    }

    #[tokio::test]
    async fn missing_swap_permission_says_to_reconnect() {
        let c = fake_ctx(None);
        let AnyWallet::Fake(f) = &*c.wallet else {
            unreachable!()
        };
        f.api
            .s
            .lock()
            .unwrap()
            .fail
            .insert("belo_preview_swap".into(), WalletError::NoPermission);
        let e = propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
            .await
            .unwrap_err();
        assert!(e.contains("reconectá belo desde el panel"), "{e}");
        // y si falta recién al aprobar: la propuesta se rechaza con el mismo aviso, también en el log
        propose_swap(&c, "Grok", &conv("ARS", "USDC", "5000.00"), "x")
            .await
            .unwrap();
        f.api
            .s
            .lock()
            .unwrap()
            .fail
            .insert("belo_preview_swap".into(), WalletError::NoPermission);
        let r = super::approve(&c, 1, Some(1)).await.unwrap();
        assert!(
            r.starts_with("RECHAZADA") && r.contains("reconectá belo desde el panel"),
            "{r}"
        );
        let log = c
            .store
            .with(|s| s.log.last().unwrap().text.clone())
            .await
            .unwrap();
        assert!(log.contains("reconectá belo"), "{log}");
        assert_eq!(n_calls(&c, "belo_confirm_swap"), 0);
    }

    #[tokio::test]
    async fn swap_works_in_sim_without_touching_the_usdc_balance() {
        let c = sim_ctx();
        let r = propose_swap(&c, "Grok", &conv("ARS", "USDC", "12000.00"), "x")
            .await
            .unwrap();
        assert!(r.contains("10.00 USDC"), "{r}"); // 1200 ARS por USD por defecto
        assert!(super::approve(&c, 1, Some(1))
            .await
            .unwrap()
            .starts_with("EN ESPERA"));
        let spent = c
            .store
            .with(|s| {
                s.confirm(1).unwrap();
                (s.proposals[0].status, s.spent_cents, s.wallet.balance())
            })
            .await
            .unwrap();
        assert_eq!(spent, (Status::Executed, 0, 15_000));
    }

    #[tokio::test]
    async fn advisory_tools_work_in_sim() {
        let c = sim_ctx();
        let r = collections(&c, &json!({})).await.unwrap();
        assert_eq!(r["meses"].as_array().unwrap().len(), 3);
        assert_eq!(r["regularidad"], "estable");
        let r = budget(&c, &json!({"fijos": "100.00", "impuestos_pct": 20}))
            .await
            .unwrap();
        assert!(r["reparto"]["entretenimiento"].is_string());
        let r = goal(
            &c,
            &json!({"monto_meta": "500.00", "aporte_mensual": "100.00"}),
        )
        .await
        .unwrap();
        assert_eq!(r["meses"], 5);
        assert!(r["interes_estimado"].is_null());
    }
}
