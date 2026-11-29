# Conectar un agente externo (Grok, Instinct, Claude, cualquier cliente MCP)

belo-agent es una capa de reglas entre un agente y belo. El agente externo se conecta por MCP y **solo puede proponer y consultar**. Aprobar, rechazar, confirmar, cambiar reglas y pausar son del humano, en el panel.

- URL: `https://<tu-proyecto>.vercel.app/mcp` (local: `http://localhost:8787/mcp`)
- Transporte: Streamable HTTP, sin estado, respuestas JSON (sin SSE). `GET /mcp` da 405.
- Autenticación: `Authorization: Bearer <token>`. Los tokens se definen en el servidor con `AGENT_TOKENS="Grok:<token>,Claude Desktop:<token>"` (24+ caracteres cada uno, únicos). El nombre queda registrado como autor de cada propuesta en el panel.
- Herramientas:
  - Finanzas (solo lectura): `ver_finanzas` (saldos con rendimiento, alcancías, cobrado en 30 y 90 días) y `ver_guia {tema}`, que devuelve la skill a seguir: `perfil-cliente`, `presupuesto-freelance`, `plan-ahorro-belo` o `salidas-freeticket`.
  - Cuentas del servidor (solo lectura, centavos enteros, montos siempre string decimal, todo estimado): `ver_cobros {meses?: 1-6}` (cobros por bloque de 30 días, promedio y regularidad), `calcular_presupuesto {fijos, impuestos_pct, emergencia_pct?, ahorro_pct?, entretenimiento_pct?}` (base prudente y reparto redondeado para abajo; solo sugiere, no cambia `fun_pct`) y `simular_meta {monto_meta, ya_tengo?, meses? | aporte_mensual?}` (aporte o meses necesarios, con interés estimado si belo informa tasa). El bot pregunta y explica; no hace las cuentas.
  - Salidas: `ver_reglas`, `buscar_eventos {q?, city?}`, `ver_disponibilidad {slug}`, `proponer_compra {slug, ticket_type_id, qty, reason}`, `estado_compra {id}`.
  - Convertir pesos (ARS) a dólares digitales (USDC/USDT) o al revés: `cotizar_conversion {de, a, monto}` solo cotiza (cuánto sale, cuánto recibe, tasa, comisión, vencimiento y `debits`; no mueve plata) y `proponer_conversion {de, a, monto, reason}` crea una propuesta que **siempre** espera a la persona en el panel (aunque sea chica; pausado se rechaza) y no gasta el presupuesto de entretenimiento. `monto` es lo que sale, en la moneda `de`, string decimal. Al aprobar, el servidor cotiza de nuevo; si lo que recibís empeora más de 1 %, no confirma y pide aprobar otra vez; si no, queda esperando la aprobación en la app de belo. Se sigue con `estado_compra {id}`. Una sola conversión abierta por agente; tope por propuesta `SWAP_MAX_USD` (500 USD por defecto, medido en dólares) y se valida contra el saldo de la moneda `de`. La aprobación del panel va atada a la cotización que vio la persona (si cambió, 409). Requiere el permiso `swaps:execute`: **reconectá belo** desde el panel.
- Para agentes que leen la web: `GET /llms.txt` (índice) y `GET /guias/<tema>.md` (cada skill en markdown, sin token).

## Flujo de asesoría (Grok bot, Instinct)

Estos bots tienen memoria propia: belo-agent no guarda el perfil, lo guarda el bot.

1. `ver_guia {tema: "perfil-cliente"}` → `ver_finanzas` → 6 preguntas → ficha `PERFIL BELO` que el bot guarda.
2. `ver_guia {tema: "presupuesto-freelance"}` → `ver_cobros` → `calcular_presupuesto` → reparto de lo cobrado y % de entretenimiento (la persona lo guarda en el panel).
3. `ver_guia {tema: "plan-ahorro-belo"}` → `simular_meta` por cada meta → plan de 3 a 5 pasos con montos y fechas. Si el plan pasa pesos a dólares: `cotizar_conversion` y, con el sí de la persona a esa cotización, `proponer_conversion`; la aprueba ella en el panel y en belo. El agente no mueve plata.
4. A los 30 días o con un cobro grande: `ver_finanzas` otra vez y comparar con el plan.

Las alcancías necesitan el permiso `vaults:read` en belo. Si conectaste belo antes de este cambio, volvé a conectarlo desde el panel para que aparezcan; mientras tanto vienen en `null`.

Generá un token largo por agente (`openssl rand -hex 24`) y revocalo sacándolo de `AGENT_TOKENS`.

## Probar con curl

```bash
URL=https://<tu-proyecto>.vercel.app/mcp
TOKEN=<tu token de agente>

curl -s $URL -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

curl -s $URL -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ver_reglas","arguments":{}}}'
```

Sin token o con uno desconocido responde 401 con `WWW-Authenticate: Bearer`.

## Grok

- **grok.com**: conector personalizado con la URL de arriba y el token como bearer, si el conector lo permite.
- **API de xAI**: herramienta MCP remota con `server_url` (la URL de arriba) y el token en `authorization`. Detalle en <https://docs.x.ai/developers/tools/remote-mcp>.

## Instinct

Cualquier bot con cliente MCP remoto: URL `/mcp` y el token como `Authorization: Bearer`. Si solo acepta un prompt de sistema y herramientas HTTP, que lea `/llms.txt` y las guías en `/guias/<tema>.md`.

## Claude

- **Claude Code**: `claude mcp add --transport http belo-agent $URL --header "Authorization: Bearer $TOKEN"`.
- **claude.ai (conector personalizado) / Claude Desktop**: agregá la URL como conector remoto. Si el cliente solo ofrece OAuth y no acepta un bearer fijo, no va a poder autenticarse (todavía no hay OAuth: ver abajo); en ese caso usá Claude Code o la API.
- **API de Claude (MCP connector)**: en `mcp_servers` poné `{"type":"url","url":"<URL>","name":"belo-agent","authorization_token":"<TOKEN>"}`.

## Cualquier cliente MCP

Cualquier cliente que hable Streamable HTTP y pueda mandar un header `Authorization: Bearer` sirve. El método `initialize` devuelve en `instructions` cómo funciona el servidor.

## Qué NO está probado

No se corrió ninguna prueba de punta a punta con Grok ni con Claude: lo verificado es el protocolo con tests automáticos y curl local. Los pasos de cada cliente siguen su documentación y pueden cambiar.

ponytail: tokens por variable de entorno; tokens administrados desde el panel y OAuth, después.
