//! Belo simulado: saldo en USDC y tarjeta que paga en COP.
// ponytail: simulado en memoria; cambiar `charge` por la llamada al MCP/API de Belo cuando haya credenciales.
use serde::Serialize;

#[derive(Serialize)]
pub struct Wallet {
    pub usdc_cents: i64,
    pub cop_per_usd: i64,
}

impl Wallet {
    /// COP → centavos de USD, redondeando hacia arriba (nunca cobrar de menos).
    pub fn cop_to_cents(&self, cop: i64) -> i64 {
        (cop * 100 + self.cop_per_usd - 1) / self.cop_per_usd
    }

    pub fn charge(&mut self, cents: i64, id: u64) -> Result<String, String> {
        if cents > self.usdc_cents {
            return Err("saldo insuficiente".into());
        }
        self.usdc_cents -= cents;
        Ok(format!("BELO-SIM-{id:04}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rounds_up() {
        let mut w = super::Wallet {
            usdc_cents: 5_000,
            cop_per_usd: 4_000,
        };
        assert_eq!(w.cop_to_cents(100_710), 2_518); // 25.1775 → 25.18
        assert_eq!(w.cop_to_cents(4_000), 100);
        assert!(w.charge(6_000, 1).is_err());
        assert!(w.charge(5_000, 1).is_ok());
        assert_eq!(w.usdc_cents, 0);
    }
}
