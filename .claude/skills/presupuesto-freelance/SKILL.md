---
name: presupuesto-freelance
description: Arma el presupuesto de un freelancer con sus cobros reales en belo. Calcula cuánto cobró (30 días y promedio de 3 meses), propone cómo repartirlo (impuestos, gastos fijos, ahorro en USDC, entretenimiento) y fija el saldo de entretenimiento que usa belo-agent para comprar entradas. Úsala cuando la persona pida "cuánto puedo gastar", "armame un presupuesto", "cómo reparto lo que cobré", "cuánto separo para impuestos" o "qué hago con mis dólares". Solo lee: nunca mueve plata.
---

# Presupuesto freelance con belo

Un freelancer cobra irregular. El presupuesto sale de **lo que entró de verdad** a su cuenta de belo, no de un sueldo que no tiene. Esta skill **solo lee** (`account:read`, `transactions:read`). Si el plan necesita mover plata (convertir, ahorrar en otra moneda), se cotiza con la skill `belo` y la persona aprueba cada operación en belo.

## 0. Conectado por MCP (Grok, Instinct): las cuentas las hace el servidor

Si tenés las herramientas de belo-agent, **no hagas las cuentas a mano** (los floats y el redondeo fallan, y no hay que inventar tasas). Preguntá solo lo que falta (gastos fijos y % de impuestos de su régimen) y llamá:

1. `ver_cobros {meses: 3}`: cobros por bloque de 30 días, promedio y `regularidad` (estable, irregular, sin_historial).
2. `calcular_presupuesto {fijos: "600.00", impuestos_pct: 20}` (opcionales `emergencia_pct`, `ahorro_pct`, `entretenimiento_pct`; por defecto 15, 10 y 5): devuelve la base prudente, el reparto en montos string redondeados para abajo, lo que sobra y una `alerta` con el `faltante` si los fijos más los impuestos no entran.

Tu trabajo es explicar el resultado en simple. No cambies los montos, no recalcules y no sumes monedas distintas. `calcular_presupuesto` solo sugiere: el % de entretenimiento (`entretenimiento_pct_sugerido`) lo guarda la persona en el panel (paso 4). Los pasos 1 a 3 siguientes son el camino de Claude Code con el CLI.

## 1. Leer los cobros (CLI, Claude Code)

Con el CLI (`belo`, ver la skill `belo`) o los tools del MCP de belo:

```bash
belo balances
belo txs --type deposit  --from <hace 30 días ISO> --limit 100
belo txs --type transfer --from <hace 30 días ISO> --limit 100
# lo mismo con --from de hace 90 días para el promedio
```

Qué cuenta como cobro (la misma regla que `incoming_cents` en `src/belo.rs`):

- `status = success`. Lo pendiente o fallido no cuenta.
- `type = deposit`: siempre es plata que entró.
- `type = transfer`: es un cobro solo si el comprobante (`receipt`) **no debita nada** (`debits` vacío). Si debita, la mandó la persona. Sin comprobante no se cuenta: mejor quedarse corto.
- Swaps, retiros y pix **no** son ingresos: son la misma plata cambiando de forma.
- Paginá con `--page` mientras `nextPage` no sea null.

## 2. Calcular (sin floats)

Los montos son strings decimales. Pasalos a centavos enteros antes de sumar y redondeá **hacia abajo** todo lo que sea "podés gastar".

| Dato | Cálculo |
|---|---|
| Cobrado 30 días | suma de los cobros de los últimos 30 días |
| Promedio mensual | cobros de 90 días ÷ 3 |
| Base prudente | **el menor** de los dos (un mes bueno no es un sueldo) |
| Por moneda | separá USDC, USDT y ARS: no los sumes sin tasa. Si hace falta tasa, cotizá un swap con `belo swap …` (cotizar no mueve plata) y decí qué tasa usaste |

## 3. Proponer el reparto

Arrancá con este punto de partida y ajustalo a lo que diga la persona (son porcentajes de la base prudente):

| Bolsillo | % sugerido | Para qué |
|---|---|---|
| Impuestos | 15–25 | lo que va a tener que pagar (monotributo, retenciones, IVA). Preguntá su régimen; no lo supongas |
| Gastos fijos | lo que diga | alquiler, servicios, herramientas de trabajo |
| Fondo de emergencia | 10–20 | hasta juntar 3–6 meses de gastos fijos, en USDC |
| Ahorro / inversión | 10 | lo que sobra después de lo anterior |
| **Entretenimiento** | 5–10 | salidas. Esto es lo que el agente puede gastar en entradas |

Mostralo como tabla con monto en la moneda de la persona y en USD. Si los fijos más impuestos superan la base, decilo claro y proponé entretenimiento 0.

## 4. Fijar el saldo de entretenimiento en belo-agent

El % de entretenimiento se guarda como regla en el panel de belo-agent ("Saldo de entretenimiento: % de lo que cobraste en 30 días") o con `POST /api/rules` (`fun_pct`, entero 0–100). El servidor recalcula el monto solo con los cobros reales de belo (`policy::budget`): nunca le pases un monto calculado por vos. Cambiar reglas es del humano: proponé el %, que la persona lo guarde.

## 5. Estrategias que sí se pueden (y las que no)

- **Proteger del peso**: proponé convertir parte de los ARS a USDC con `belo swap`. Es una cotización que la persona aprueba en belo, una por una.
- **Rendimiento**: `belo balances` muestra `yield` en las monedas que pagan interés. Si existe, mencioná la tasa anual exacta que devuelve belo. Sin `yield` no hay interés (que no es lo mismo que 0%).
- **Trading automático: no.** belo exige que la persona apruebe cada operación, y un agente que opera solo con plata real va contra las reglas del producto. Podés proponer un rebalanceo con montos y motivo; la persona decide.
- Nunca prometas rendimientos ni des el reparto como asesoramiento fiscal: es un punto de partida.
