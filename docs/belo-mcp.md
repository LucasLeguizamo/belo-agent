# belo MCP (guía oficial hackathon 27/11, resumida)

> Para agentes con terminal conviene el CLI `belo` (`src/bin/belo.rs`) y su skill (`.claude/skills/belo/SKILL.md`): mismos tools, sin schemas en contexto y con `tx --wait`.

- URL: `https://b2b.belo.app/mcp` · HTTP · OAuth con registro dinámico (sin client ID/secreto).
- Claude Code: `claude mcp add --transport http belo https://b2b.belo.app/mcp` → `/mcp` → belo → autenticar. Si falla con "Dynamic Client Registration rejected (HTTP 403)", ver abajo.
- Login con Google (si el mail de belo es Gmail) o código por correo. El mail tiene que estar dado de alta por belo.
- Permisos: "Consultar" tildado; "Operar" (transferir, convertir, retirar por pix) destildado por defecto. Tool sin permiso = no se tildó → reconectar.
- Mover plata = 2 pasos: el agente pide cotización → link de belo (destino, monto, comisión) → la persona pide código por correo y confirma. El agente se entera solo. Link vence a los 15 min; si venció, nueva cotización. Montos chicos.
- Puede: saldos, direcciones de depósito, movimientos, contactos, alcancías; transferir a belo (belotag/mail), CVU/CBU/alias, dirección cripto; convertir monedas; retirar por pix.
- Desconectar: quitar el conector; el acceso dura 15 min más.
- Errores: "No encontramos tu cuenta" (Google con otro mail → usar código), "No pudimos iniciar sesión" (mail no dado de alta), 429 (esperar 1 min). ChatGPT web y Grok no conectan.

## Fix: "Dynamic Client Registration rejected (HTTP 403)" en Claude Code

Cloudflare bloquea el registro automático que hace Claude Code (devuelve 403 con HTML). El servidor de OAuth real es `https://bifrost.belo.app` y su `/oauth/register` sí acepta el registro hecho a mano. Se registra un cliente propio y se le pasa a Claude Code:

```bash
CID=$(curl -s -X POST https://bifrost.belo.app/oauth/register \
  -H 'content-type: application/json' \
  -d '{"client_name":"Claude Code","redirect_uris":["http://localhost:33418/callback"],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"}' \
  | python3 -c 'import sys,json;print(json.load(sys.stdin)["client_id"])')
claude mcp remove belo 2>/dev/null
claude mcp add --transport http --client-id "$CID" --callback-port 33418 belo https://b2b.belo.app/mcp
```

Después: `/mcp` → belo → Authenticate. En la consola del navegador aparece un error de CSP sobre `static.cloudflareinsights.com/beacon.min.js`: es inofensivo y no afecta el login.

## Spec de los tools (relevada el 27/11 con Claude Code conectado)

18 tools. Todos actúan sobre la única cuenta autorizada: no se elige cuenta, y un id de otra cuenta da `not_found`. Los montos van siempre como string decimal (`"1500.00"`), nunca como float. No hay tools para cobrar (links de belo pay).

### Consultar (solo lectura)

| Tool | Para qué | Parámetros | Scope |
|---|---|---|---|
| `belo_get_balances` | Saldo por moneda, rendimiento (`yield.rate`) y ganado (`earned`) | ninguno | `account:read` |
| `belo_list_transactions` | Historial, de más nuevo a más viejo | `currency`, `from`/`to` (ISO-8601), `type` (deposit, withdrawal, swap, transfer, pix_payout), `page`, `limit` (1-100, default 20); todos opcionales | `transactions:read` |
| `belo_get_transaction` | Estado de una operación: `awaiting_approval` → `pending` → `success` o `failed` | `transactionId` uuid | `transactions:read` |
| `belo_get_deposit_addresses` | Direcciones para fondear, por moneda y red | `currency` opcional | `deposits:read` |
| `belo_get_transfer_networks` | Redes, `minAmount`, `maxAmount` y `fee` para enviar una moneda; se llama antes de `preview_transfer` | `currency` (pesos argentinos = "ARGt") | `transfers:read` |
| `belo_list_contacts` | Agenda (hasta 30: propios, favoritos, recientes) | `search`, `addressType`; opcionales | `contacts:read` |
| `belo_get_contact` | Un contacto con todas sus cuentas | `contactId` (hex de 24) | `contacts:read` |
| `belo_list_vaults` / `belo_get_vault` | Alcancías y lo que ganaron; no se puede mover plata hacia o desde ellas | `currencyCode` / `vaultId` | `vaults:read` |

### Mover plata: preview → confirm

| Tool | Para qué | Parámetros | Scope |
|---|---|---|---|
| `belo_preview_transfer` | Cotiza un envío: belo→belo, retiro de ARS a CVU/CBU/alias o envío cripto. No debita nada | `address`, `addressType` (BELOTAG, EMAIL, USER, CVU, CBU, ALIAS, QR, DEPAY_QR, redes cripto), `currency`, `quoteAmount`, `quoteCurrency` opcional | `transfers:initiate` |
| `belo_confirm_transfer` | Envía los fondos. Irreversible | `transactionId`, `waitForApproval` | `transfers:initiate` |
| `belo_preview_swap` | Cotiza una conversión | `pairCode` ("USDT/ARGt"), `quoteAmount`, `quoteCurrency`, `type` (BUY o SELL respecto de la moneda base) | `swaps:execute` |
| `belo_confirm_swap` | Ejecuta el swap. Irreversible | `transactionId`, `waitForApproval` | `swaps:execute` |

El preview devuelve `id`, `amount`, `fee`, `exchangeRate`, `expiresAt` y `debits` (qué saldos pagan y cuánto sale de cada uno). Todo eso se le muestra a la persona antes de confirmar.

### Pix (pagos en reales)

| Tool | Para qué | Parámetros | Scope |
|---|---|---|---|
| `belo_accept_pix_payout_terms` | Aceptación legal de los términos. Va una sola vez, antes que lo demás, y solo con un "sí" explícito de la persona | `acceptedTerms: true`, `requestId` opcional, `waitForApproval` | `pix:write` |
| `belo_find_pix_recipient` | Titular de una clave pix (CPF, CNPJ, email, teléfono, EVP o QR). Gasta una búsqueda del cupo de la cuenta por llamada | `address` | `pix:read` |
| `belo_get_pix_payout_price` | Precio actual del par de liquidación. Informativo, no reserva nada | `brlAmount` opcional | `pix:read` |
| `belo_preview_pix_payout` | Cotiza el pago; devuelve `brlAmount`, `recipientName`, `fee`, `exchangeRate`, `expiresAt` y `debits` | `address`, `amount` (BRL) | `pix:write` |
| `belo_confirm_pix_payout` | Envía el pago. Irreversible | `transactionId`, `waitForApproval` | `pix:write` |

### Cómo se comportan los confirm

- No ejecutan directo: la operación queda en `awaiting_approval` hasta que la persona aprueba en la app de belo, o desde un link de belo que el agente le pasa sin abrirlo él. Con link, el agente vuelve a llamar con `waitForApproval: true`.
- En la página de aprobación belo vuelve a cotizar: la cotización anterior y su vencimiento dejan de valer. Si cambia el monto, hace falta una aprobación nueva.
- La liquidación es asincrónica: hay que consultar `belo_get_transaction` hasta `success` o `failed`. Si la aprobación es rechazada o vence, queda `failed` y no se movió nada.
- La clave de idempotencia sale del `transactionId` y el agente no la elige. Repetir un confirm es seguro, pero devuelve la respuesta original, no el estado actual: ante un timeout, primero se consulta `belo_get_transaction`.

### Monedas

La cuenta muestra BTC, ETH, USDT, USDC, SOL, BRAt, ARGt, MEXt, CHLt, COLt, BOLt y PERt. COLt (pesos colombianos tokenizados) es la que interesa para pagar entradas de FreeTicket, que cobra en COP; falta confirmar con `belo_get_transfer_networks` si se puede enviar afuera.
