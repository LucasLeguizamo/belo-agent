//! Reglas del usuario. Código puro y determinista: el modelo propone, esto decide.
use serde::{Deserialize, Serialize};

/// Montos en centavos de USD (enteros, sin floats en el camino del dinero).
#[derive(Serialize, Deserialize, Clone)]
pub struct Rules {
    pub budget_cents: i64,
    pub auto_approve_max_cents: i64,
    pub max_tickets: u32,
    pub paused: bool,
    /// Saldo de entretenimiento: % de lo cobrado en los últimos 30 días. 0 = usar `budget_cents` fijo.
    #[serde(default)]
    pub fun_pct: u32,
}

/// Presupuesto efectivo. Con `fun_pct` > 0 sale de los ingresos reales (`income`), no de un número fijo.
/// Sin ingresos conocidos (belo no respondió) cae al fijo: nunca inventa un presupuesto más alto.
pub fn budget(r: &Rules, income: Option<i64>) -> i64 {
    match income {
        Some(i) if r.fun_pct > 0 => {
            i.max(0).saturating_mul(r.fun_pct.min(100) as i64) / 100 // redondea hacia abajo
        }
        _ => r.budget_cents,
    }
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Auto,
    NeedsApproval(String),
    Reject(String),
}

/// `spent` ya incluye lo gastado + lo pendiente + lo que espera confirmación en belo;
/// `balance` es el saldo libre (sin lo reservado por cotizaciones vivas).
pub fn evaluate(r: &Rules, spent: i64, balance: i64, amount: i64, qty: u32) -> Decision {
    use Decision::*;
    if amount <= 0 {
        return Reject("El monto de la compra tiene que ser mayor a cero.".into());
    }
    if r.paused {
        return Reject("El agente está pausado: no puede gastar.".into());
    }
    if qty == 0 || qty > r.max_tickets {
        return Reject(format!(
            "Son {qty} entradas y tu regla permite máximo {} por compra.",
            r.max_tickets
        ));
    }
    if amount > balance {
        return Reject(format!(
            "Saldo insuficiente en Belo: cuesta {} y tenés {}.",
            usd(amount),
            usd(balance)
        ));
    }
    if spent + amount > r.budget_cents {
        return NeedsApproval(format!(
            "Se pasa de tu presupuesto: llevás {} de {} y esto cuesta {}.",
            usd(spent),
            usd(r.budget_cents),
            usd(amount)
        ));
    }
    if amount > r.auto_approve_max_cents {
        return NeedsApproval(format!(
            "Cuesta {} y tu límite para comprar sin preguntar es {}.",
            usd(amount),
            usd(r.auto_approve_max_cents)
        ));
    }
    Auto
}

pub fn usd(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let c = cents.abs();
    format!("{sign}{}.{:02} USD", c / 100, c % 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    fn rules() -> Rules {
        Rules {
            budget_cents: 10_000,
            auto_approve_max_cents: 3_000,
            max_tickets: 4,
            paused: false,
            fun_pct: 0,
        }
    }

    #[test]
    fn fun_budget_from_income() {
        let fixed = rules();
        assert_eq!(budget(&fixed, Some(500_000)), 10_000); // 0% = fijo
        let fun = Rules {
            fun_pct: 10,
            ..rules()
        };
        assert_eq!(budget(&fun, Some(123_456)), 12_345); // hacia abajo
        assert_eq!(budget(&fun, Some(0)), 0); // sin cobros, sin salidas
        assert_eq!(budget(&fun, Some(-5)), 0);
        assert_eq!(budget(&fun, None), 10_000); // belo no respondió: el fijo
        let all = Rules {
            fun_pct: 250,
            ..rules()
        };
        assert_eq!(budget(&all, Some(1_000)), 1_000); // tope 100%
    }

    #[test]
    fn decide() {
        let r = rules();
        assert_eq!(evaluate(&r, 0, 15_000, 2_500, 2), Auto);
        assert_eq!(evaluate(&r, 0, 15_000, 3_000, 2), Auto); // límite inclusivo
        assert!(matches!(
            evaluate(&r, 0, 15_000, 3_001, 2),
            NeedsApproval(_)
        ));
        assert!(matches!(
            evaluate(&r, 9_000, 15_000, 2_000, 1),
            NeedsApproval(_)
        )); // se pasa del presupuesto
        assert!(matches!(evaluate(&r, 0, 1_000, 2_000, 1), Reject(_))); // sin saldo
        assert!(matches!(evaluate(&r, 0, 15_000, 100, 5), Reject(_))); // demasiadas entradas
        assert!(matches!(evaluate(&r, 0, 15_000, 100, 0), Reject(_)));
        let paused = Rules {
            paused: true,
            ..rules()
        };
        assert!(matches!(evaluate(&paused, 0, 15_000, 100, 1), Reject(_)));
        assert!(matches!(evaluate(&r, 0, 15_000, 0, 1), Reject(_))); // monto 0
        assert!(matches!(evaluate(&r, 0, 15_000, -500, 1), Reject(_)));
        assert_eq!(usd(2_518), "25.18 USD");
    }
}
