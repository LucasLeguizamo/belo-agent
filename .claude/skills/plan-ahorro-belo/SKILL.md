---
name: plan-ahorro-belo
description: Arma un plan de ahorro e inversión que se puede ejecutar dentro de belo, a partir de la ficha de perfil-cliente y del presupuesto. Usa solo lo que belo ofrece de verdad (saldos en dólares digitales con rendimiento, alcancías por meta, conversión de pesos a USDC con aprobación) y lo traduce en pasos concretos con montos y fechas. Úsala cuando pidan "cómo ahorro", "en qué invierto", "protegeme del peso", "quiero juntar para X" o después de perfilar. El agente propone; la persona ejecuta y aprueba cada movimiento en belo.
---

# Plan de ahorro e inversión con belo

Entrada: la ficha de `perfil-cliente` y el reparto de `presupuesto-freelance`. Si no hay ficha, hacé primero `perfil-cliente`. Salida: un plan de 3 a 5 pasos, cada uno con monto, moneda, cuándo y **quién lo hace**.

## Qué se puede hacer en belo (y qué no)

| Herramienta de belo | Sirve para | Quién la ejecuta |
|---|---|---|
| Saldo en USDC / USDT | ahorrar en dólares digitales; si `rendimiento` trae tasa, esa plata rinde sola | la persona, ya está |
| Alcancías | separar plata por meta (emergencia, viaje, equipo) y ver cuánto ganó | la persona, en la app de belo. Desde agentes solo se leen |
| Convertir pesos (ARS) a USDC/USDT | proteger del peso lo que no se gasta este mes | `cotizar_conversion` cotiza; `proponer_conversion` la deja pendiente y la persona la aprueba en el panel y en belo, una vez por operación |
| Saldo de entretenimiento (belo-agent) | ponerle techo a las salidas, como % de lo cobrado | la persona guarda el % en el panel |

**No hay**: acciones, bonos, plazo fijo, cripto volátil, trading automático ni débitos programados desde los agentes. Si la persona los pide, decí que desde acá no se puede y que no lo vas a improvisar con transferencias. Nunca prometas un rendimiento: citá la tasa que da belo hoy y aclará que puede cambiar.

## Orden de prioridades (no lo saltees)

1. **Deuda cara.** Si la ficha marca deuda con cuota > 30 % del ingreso, el primer paso es pagarla. Nada de ahorro "de inversión" antes.
2. **Impuestos.** Separar el % de impuestos del presupuesto apenas entra cada cobro. Va en USDC si el pago es en meses; en la moneda del impuesto si vence ya.
3. **Fondo de emergencia.** Meta: 3 meses de gastos fijos (6 si el ingreso es irregular), en USDC o USDT, en una alcancía "Emergencia". Aporte mensual = (meta − colchón actual) ÷ meses hasta la fecha, como máximo el % de ahorro del presupuesto.
4. **Metas con fecha.** Una alcancía por meta. Aporte mensual = (monto − lo que hay) ÷ meses que faltan. Si no entra en el presupuesto, mostrá la fecha realista en vez de forzar el monto.
5. **Excedente según perfil** (recién con fondo de emergencia completo):

| Perfil aplicado | Qué hacer con lo que sobra |
|---|---|
| Conservador | todo en el dólar digital que rinda más según `rendimiento`; nada en pesos más allá del gasto del mes |
| Moderado | igual, y convertir los pesos sobrantes a USDC una vez por mes, en el mismo día (promedia el tipo de cambio) |
| Dinámico | igual que moderado. belo no ofrece activos de más riesgo desde acá: decilo en vez de inventar uno |

## Cálculos

- Conectado por MCP (Grok, Instinct): para una meta, **no calcules el aporte ni los meses a mano**: llamá `simular_meta {monto_meta, ya_tengo?, meses | aporte_mensual}`. Con `meses` devuelve el aporte mensual necesario; con `aporte_mensual`, los meses necesarios. Trae el interés estimado con la tasa anual que informa belo (null y una nota si belo no informa tasa: no inventes una) y todo viene marcado como estimado. Para el fondo de emergencia usá el mismo tool con la meta de 3 o 6 meses de fijos. El resto de esta sección es el camino de Claude Code (CLI).

- Todo en centavos enteros, montos como string decimal. Redondeá **para abajo** lo que se aparta y lo que se puede gastar.
- No sumes ARS con USD sin una tasa. Para la tasa, cotizá la conversión: `cotizar_conversion {de: "ARS", a: "USDC", monto}` por MCP (o `belo swap` en el CLI): cotizar no mueve plata. Sin ninguno de los dos, mostrá el plan solo en USD y pedile a la persona la tasa que ve en la app. Decí qué tasa usaste y cuándo vence.
- Interés estimado de un mes = saldo × tasa anual ÷ 12, marcado como "estimado con la tasa de hoy".

## Formato del plan

```
PLAN BELO · <nombre> · <fecha>  (perfil: <aplicado>)
1. <acción> · <monto> <moneda> · <cuándo> · lo hacés vos en la app | lo cotizo y aprobás en belo
2. ...
Al cumplirlo: emergencia <n> meses · <meta> en <fecha> · rinde estimado <monto>/mes
Revisar: <fecha, 30 días después o el próximo cobro grande>
```

Después de mostrarlo:

- Si incluye convertir pesos, ofrecé cotizarlo ahora con `cotizar_conversion` y mostrá lo que devuelve (sale, recibe, tasa, comisión, vencimiento). Solo con un sí a **esa** cotización llamá `proponer_conversion {de, a, monto, reason}`; un sí al plan no alcanza. La propuesta siempre queda pendiente: la confirmación la da la persona en el panel y después en la app de belo, y vos no la podés aprobar ni saltear. Si al aprobar la tasa empeora más de 1 %, el servidor no convierte y vuelve a pedir aprobación. Seguila con `estado_compra {id}` y decí ARS, no ARGt.
- Si cambia el % de entretenimiento, que la persona lo guarde en el panel de belo-agent. Las compras de entradas siguen la skill `salidas-freeticket`.
- Guardá el plan en la memoria del bot junto a la ficha y, en la revisión, compará lo planeado con lo que muestra `ver_finanzas`.

## Reglas

- El agente nunca mueve plata para cumplir el plan por su cuenta: propone, la persona ejecuta o aprueba.
- Punto de partida, no asesoramiento financiero ni fiscal.
- Si un dato falta (sin historial, sin permiso de alcancías), decilo y ajustá el plan; no lo rellenes.
