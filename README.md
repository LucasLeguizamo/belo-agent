# Belo Agent: compras con reglas

Un agente de IA que compra entradas para eventos con tu plata en Belo, **dentro de las reglas que vos ponés**, te pide permiso cuando una compra es importante y te explica en lenguaje simple qué hizo, por qué y cuánto gastó.

Proyecto open source para el reto de banca agéntica de Belo. Landing para presentarlo: [`landing/`](landing/README.md).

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

| | Estado | Detalle |
|---|---|---|
| Catálogo, localidades, precios y cupo | **Real** | Leídos de la API pública de [FreeTicket](https://appfreeticket.com) (`/api/public`, solo lectura). |
| Razonamiento del agente | **Real** | Claude por la Messages API, con uso de herramientas. |
| Reglas, aprobación en el panel y explicaciones | **Real** | Código determinista en Rust, con tests. |
| Billetera Belo (saldo USDC, cobro) | **Real con `BELO_MODE=real`** | MCP de belo: cotiza, la persona aprueba en belo y se espera `success`. Con `sim` (default), saldo en memoria. La tasa COP/USD es fija (`COP_PER_USD`, 4000 por defecto). |
| Saldo de entretenimiento | **Real con `BELO_MODE=real`** | Regla opcional: el presupuesto es un % de lo cobrado en belo en 30 días (depósitos y transferencias recibidas). Con `sim`, ingresos fijos (`SIM_INCOME_USD`, 1000). |
| Entrada en FreeTicket | **Real con belo real + `FT_API_KEY`** | Cuando belo confirma el pago se registra la venta en FreeTicket (`POST /api/v1/sales`, pagada fuera de la plataforma) y el QR le llega a `FT_BUYER_EMAIL`. Una sola vez por compra. Sin eso, código `FT-SIM-xxxx`. |
| Conversión ARS ↔ USDC/USDT | **Real con `BELO_MODE=real`** (permiso `swaps:execute`) | `cotizar_conversion` solo cotiza; `proponer_conversion` siempre espera a la persona en el panel, el servidor vuelve a cotizar al aprobar y la confirma en belo. Con `sim`, tasa fija `SIM_ARS_PER_USD` (1200 por defecto). La respuesta de `belo_preview_swap` no se vio contra belo real (ver el PR). |
| Estado (gastado, pendientes, historial) | **Solo en memoria** | Se pierde al reiniciar. |

Con `BELO_MODE=sim` (default) no se mueve plata de verdad.

Skills de asesoría: [`perfil-cliente`](.claude/skills/perfil-cliente/SKILL.md) (ficha del freelancer con sus datos de belo), [`presupuesto-freelance`](.claude/skills/presupuesto-freelance/SKILL.md) (reparto de lo cobrado y saldo de entretenimiento), [`plan-ahorro-belo`](.claude/skills/plan-ahorro-belo/SKILL.md) (ahorro e inversión dentro de belo) y [`salidas-freeticket`](.claude/skills/salidas-freeticket/SKILL.md) (comprar entradas con ese saldo). Los agentes sin terminal (Grok, Instinct) las leen con la herramienta MCP `ver_guia` o en `/guias/<tema>.md`; el índice para agentes está en `/llms.txt`.

Hoy la aprobación humana es un botón en nuestro panel. Con Belo real, la persona confirmaría además en Belo con un código por correo: eso todavía no está implementado.

## Próximos pasos (hacia Belo real)

Belo expone un [MCP](docs/belo-mcp.md) en `https://b2b.belo.app/mcp` (OAuth, permisos "Consultar" y "Operar", movimiento de plata en dos pasos con link que vence a los 15 minutos). El plan para reemplazar la billetera simulada está en [`docs/expertos/plan.md`](docs/expertos/plan.md). En resumen:

- Endurecer lo que ya existe: que aprobar vuelva a evaluar las reglas, que el presupuesto cuente pendientes, liberar el lock mientras se espera a Belo y escuchar solo en `127.0.0.1`.
- Un `Wallet` con dos implementaciones (simulada y Belo real) elegibles con `BELO_MODE=sim|real`, y un estado "esperando confirmación en Belo" que suma al gasto solo cuando la operación se confirma.
- El modelo nunca ve las herramientas de "Operar": el servidor cotiza con un destino fijo y compara monto, destino y moneda antes de mostrar el link.
- Crear la orden real con `POST /api/public/orders`. Queda abierto cómo se paga en COP con plata de Belo.

Para agentes con terminal hay un CLI de belo (`cargo install --path . --bin belo`) con su skill en [`.claude/skills/belo`](.claude/skills/belo/SKILL.md): usa el mismo MCP de belo sin cargar sus schemas en contexto. Para conectar agentes externos por MCP (Grok, Claude, …) mirá [`docs/conectar-agentes.md`](docs/conectar-agentes.md); para desplegar en Vercel, [`docs/deploy-vercel.md`](docs/deploy-vercel.md); en Render (gratis, sin límite de cómputo por función), [`docs/deploy-render.md`](docs/deploy-render.md).

Pendientes que dependen de terceros (acceso al MCP desde nuestra red, nombres de las herramientas, cómo se entera el agente de la confirmación) están listados en el plan.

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
- `src/agent.rs`: el loop de herramientas con Claude (modelo `claude-opus-5-5`, HTTP directo a la Messages API).
- `src/main.rs`: el servidor axum, con el panel en `public/index.html`.

## Correrlo

Necesitás Rust estable reciente (se probó con 1.96) y una API key de Anthropic.

```bash
cp .env.example .env   # poné tu ANTHROPIC_API_KEY
set -a; source .env; set +a
cargo run
# abrí http://localhost:8787
```

Variables (ver `.env.example`): `ANTHROPIC_API_KEY` (obligatoria), `PORT` (8787), `COP_PER_USD` (4000) y `FREETICKET_API` (la API pública de FreeTicket).

Ojo: el panel no tiene autenticación. Corrélo solo en tu máquina y no en una red compartida.

Tests: `cargo test`.

## Guion de demo (2 minutos)

Valores iniciales: presupuesto de 100 USD, compra sola hasta 30 USD, máximo 4 entradas por compra, saldo simulado de 150 USD. El resultado depende de los precios reales del catálogo.

1. Mostrá las reglas en el panel.
2. *"¿Qué hay de comedia en Bogotá?"*: el agente busca en el catálogo real.
3. *"Comprá 1 entrada general para el más barato"*: entra en las reglas, se ejecuta y aparece la explicación con COP → USD.
4. *"Comprá 4 entradas para el mismo show"*: supera los 30 USD y queda pendiente. La aprobás y se ejecuta.
5. Pausá al agente y pedí otra compra: la rechaza y explica por qué.

## Cómo se construyó

En `.claude/agents/` están los subagentes expertos usados para construir y revisar el proyecto (seguridad de agentes que mueven plata, integración con el MCP de Belo, ingeniería Rust y demo). Sus diagnósticos están en [`docs/expertos/`](docs/expertos/).

## Licencia

MIT
