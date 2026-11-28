//! Billetera de belo detrás de un trait. Hoy solo existe la simulada.
// ponytail: trait síncrono porque SimWallet no hace I/O; BeloWallet real (MCP) va a necesitar async (async_trait o enum).
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Vida de una cotización (belo vence a los 15 min) y de una propuesta pendiente.
pub const TTL_SECS: u64 = 15 * 60;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct Quote {
    pub id: String,
    pub approval_url: Option<String>,
    pub expires_at: u64,
}

#[derive(Debug, PartialEq)]
pub enum QuoteStatus {
    AwaitingHuman,
    Confirmed,
    Expired,
    Failed(String),
}

pub trait Wallet: Send {
    fn balance(&self) -> i64;
    /// El destino lo fija la config del servidor; nunca viene del modelo ni de un agente externo.
    fn quote(&mut self, cents: i64, destination: &str, memo: &str) -> Result<Quote, String>;
    fn status(&self, quote_id: &str) -> QuoteStatus;
    fn is_sim(&self) -> bool {
        false
    }
    /// Solo simulación: imita el paso "código por correo" de belo.
    fn confirm_sim(&mut self, _quote_id: &str) -> Result<(), String> {
        Err("Solo se confirma desde belo".into())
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
}

impl SimWallet {
    pub fn new(usdc_cents: i64) -> Self {
        Self {
            usdc_cents,
            next: 0,
            quotes: HashMap::new(),
        }
    }
}

impl Wallet for SimWallet {
    fn balance(&self) -> i64 {
        self.usdc_cents
    }

    fn quote(&mut self, cents: i64, _destination: &str, _memo: &str) -> Result<Quote, String> {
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
            },
        );
        Ok(Quote {
            id,
            approval_url: None,
            expires_at,
        })
    }

    fn status(&self, id: &str) -> QuoteStatus {
        match self.quotes.get(id) {
            None => QuoteStatus::Failed("cotización desconocida".into()),
            Some(q) if q.confirmed => QuoteStatus::Confirmed,
            Some(q) if now() >= q.expires_at => QuoteStatus::Expired,
            Some(_) => QuoteStatus::AwaitingHuman,
        }
    }

    fn is_sim(&self) -> bool {
        true
    }

    fn confirm_sim(&mut self, id: &str) -> Result<(), String> {
        if self.status(id) != QuoteStatus::AwaitingHuman {
            return Err("La cotización ya no está esperando confirmación".into());
        }
        let q = self.quotes.get_mut(id).ok_or("cotización desconocida")?;
        if q.cents > self.usdc_cents {
            return Err("saldo insuficiente".into());
        }
        self.usdc_cents -= q.cents;
        q.confirmed = true;
        Ok(())
    }
}

/// COP → centavos de USD, redondeando hacia arriba (nunca cobrar de menos).
pub fn cop_to_cents(cop: i64, cop_per_usd: i64) -> i64 {
    cop.saturating_mul(100).saturating_add(cop_per_usd - 1) / cop_per_usd
}

#[derive(Serialize)]
pub struct WalletView {
    pub usdc_cents: i64,
    pub cop_per_usd: i64,
    pub sim: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_up() {
        assert_eq!(cop_to_cents(100_710, 4_000), 2_518); // 25.1775 → 25.18
        assert_eq!(cop_to_cents(4_000, 4_000), 100);
    }

    #[test]
    fn sim_confirm_moves_money_once() {
        let mut w = SimWallet::new(5_000);
        let q = w.quote(2_000, "d", "m").unwrap();
        assert_eq!(w.status(&q.id), QuoteStatus::AwaitingHuman);
        assert_eq!(w.balance(), 5_000); // cotizar no mueve plata
        w.confirm_sim(&q.id).unwrap();
        assert_eq!(w.status(&q.id), QuoteStatus::Confirmed);
        assert_eq!(w.balance(), 3_000);
        assert!(w.confirm_sim(&q.id).is_err()); // no se cobra dos veces
        assert!(w.quote(0, "d", "m").is_err());
    }
}
