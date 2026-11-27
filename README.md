# Belo Agent: compras con reglas

Un agente de IA que compra entradas para eventos con tu plata en Belo, **dentro de las reglas que vos ponés**, te pide permiso cuando una compra es importante y te explica en lenguaje simple qué hizo, por qué y cuánto gastó.

Proyecto open source para el reto de banca agéntica de Belo.

## El problema

Tenés tu plata en dólares digitales (USDC) en Belo y querés ir a un show en Colombia, donde todo se cobra en pesos colombianos. Hoy tenés que buscar el evento, calcular la conversión, controlar cuánto llevás gastado en salidas este mes y pagar. Un agente puede hacerlo por vos, pero solo si confiás en que **no se va a pasar**.

## Cómo resuelve el reto

| Requisito | Cómo lo cumple |
|---|---|
| **Reglas claras** | Vos definís el presupuesto del mes, hasta cuánto puede comprar sin preguntarte, el máximo de entradas por compra y un botón para pausar al agente. Las reglas viven en código determinista (`src/policy.rs`), no en el prompt: el modelo **propone** y las reglas **deciden**. |
| **Control humano** | Una compra que supera tu límite o se pasa del presupuesto queda pendiente hasta que la apruebes o la rechaces en el panel. Sin saldo, con más entradas de las permitidas o con el agente pausado, se rechaza directamente. |
| **Transparencia** | Cada operación deja una explicación en "Qué hizo el agente": qué compró, el monto en COP y en USD, la tasa usada, el motivo, quién la aprobó y cuánto presupuesto te queda. |

El precio **nunca sale del modelo**: el servidor lo vuelve a leer de FreeTicket (`buyerTotal`, que ya incluye la tarifa de servicio y el IVA) antes de aplicar las reglas.

## Qué es real y qué está simulado

- **Real:** el catálogo, las localidades, los precios y el cupo, leídos de la API pública de [FreeTicket](https://appfreeticket.com) (`/api/public`, solo lectura).
- **Simulado:** la billetera Belo (saldo en USDC, cobro y tasa COP/USD) y la orden. No se usan datos reales de usuarios ni se mueve plata de verdad.

Para pasar a producción hay que reemplazar `belo::Wallet::charge` por el MCP o la API de Belo y crear la orden real con `POST /api/public/orders`, que devuelve un `checkoutUrl` para pagar con la tarjeta Belo.

## Arquitectura

```mermaid
flowchart LR
  U[Persona] -->|pide en el chat| A[Agente Claude<br/>tool use]
  U -->|define reglas, aprueba o rechaza| P
  A -->|search_events / get_availability| FT[FreeTicket API pública]
  A -->|propose_purchase| P{Reglas<br/>policy.rs}
  P -->|dentro de los límites| X[Ejecutar: cobro Belo + orden]
  P -->|supera el límite o el presupuesto| Q[Pendiente de aprobación]
  P -->|sin saldo / pausado / demasiadas| R[Rechazo explicado]
  Q -->|aprobada| X
  X --> L[Explicación en lenguaje simple]
```

- `src/policy.rs`: las reglas (puras y con tests).
- `src/belo.rs`: la billetera Belo simulada. La conversión redondea hacia arriba para no cobrar nunca de menos.
- `src/freeticket.rs`: el cliente de la API pública de FreeTicket.
- `src/agent.rs`: el loop de herramientas con Claude (`claude-opus-5-5`, HTTP directo a la Messages API).
- `src/main.rs`: el servidor axum, con el panel en `static/index.html`.

## Correrlo

Necesitás Rust 1.85 o posterior y una API key de Anthropic.

```bash
cp .env.example .env   # poné tu ANTHROPIC_API_KEY
set -a; source .env; set +a
cargo run
# abrí http://localhost:8787
```

Tests: `cargo test`.

## Guion de demo (2 minutos)

1. Mostrá las reglas: presupuesto de 100 USD, compra sola hasta 30 USD, máximo 4 entradas.
2. *"¿Qué hay de comedia en Bogotá?"*: el agente busca en el catálogo real.
3. *"Comprá 1 entrada general para el más barato"*: entra en las reglas, se ejecuta y aparece la explicación con COP → USD.
4. *"Comprá 4 entradas para el mismo show"*: supera los 30 USD y queda pendiente. La aprobás y se ejecuta.
5. Pausá al agente y pedí otra compra: la rechaza y explica por qué.

## Licencia

MIT
