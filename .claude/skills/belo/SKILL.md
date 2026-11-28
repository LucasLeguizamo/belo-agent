---
name: belo
description: Opera la cuenta de belo (saldos, movimientos, contactos, alcancías, transferencias belo/CVU/CBU/alias/cripto, swaps entre monedas y retiros por pix) con el CLI `belo`, que habla con el MCP de belo (https://b2b.belo.app/mcp) sin cargar sus 18 schemas en el contexto. Úsala cuando la persona pida ver saldo o movimientos, mandar o convertir plata, pagar por pix, esperar una aprobación de belo, o cuando haya que depurar el MCP de belo. Mueve plata real: seguí las reglas al pie de la letra.
---

# belo (CLI para agentes)

`belo` es un cliente de terminal del MCP de belo. Mismo servidor, mismos tools, misma aprobación humana en belo; cambia la forma:

| Problema con el MCP para un agente | Qué hace el CLI |
|---|---|
| 18 schemas + instrucciones largas en contexto aunque no se use belo (las instrucciones llegan truncadas) | Nada en contexto hasta que se usa; las reglas viven en esta skill |
| Una intención = 4-7 tool calls (networks → contacts → preview → confirm → get_transaction × N) | Comandos por intención y una línea `next:` con el comando exacto que sigue |
| Polling de `belo_get_transaction` turno a turno, cada uno con JSON completo | `belo tx <id> --wait`: bloquea hasta `success`/`failed` y devuelve una línea |
| Respuestas con nulls y envoltorios | JSON en una línea, sin nulls ni vacíos; listas en JSONL; `--json` para el crudo |
| Login de Claude Code roto (DCR 403 de Cloudflare) | `belo login` registra su cliente en bifrost y guarda la sesión local |

Con shell disponible, usá el CLI. El MCP queda para clientes sin terminal (Claude Desktop/web, ChatGPT): ahí aplican las mismas reglas.

## Setup

```bash
cargo install --path ~/Documents/Makers/belo-agent --bin belo --locked   # una vez
belo login             # solo consultar. Abre el navegador: Google o código por correo
belo login --operate   # además transferir, convertir y pix (tildar «Operar» en belo)
```

El login lo hace la persona (pedile que corra `! belo login`). Sesión en `~/.config/belo/profiles/<perfil>.json` (0600), se renueva sola. Error `fix: belo login` → sesión vencida o sin permisos.

### Varias cuentas (perfiles)

Cada perfil es una cuenta de belo logueada; pueden estar todas abiertas a la vez.

```bash
belo login --profile personal                # una sesión por cuenta
belo login --profile empresa --operate
belo profiles                                # lista; * = activa, y si puede consultar u operar
belo use empresa                             # cambia la cuenta activa (persistente)
belo balances --profile personal             # una sola vez, sin cambiar la activa
BELO_PROFILE=personal belo txs               # idem, para un proceso o script
```

Prioridad: `--profile` > `BELO_PROFILE` > `belo use` > `default`. Antes de cotizar o confirmar con más de un perfil, decile a la persona desde qué cuenta sale la plata. Cotizá y confirmá con el mismo perfil (un id de otra cuenta da `not_found`). Si hay agentes en paralelo, pasá `--profile` explícito en vez de `belo use`, porque `use` cambia la cuenta activa para todos.

## Comandos

```
balances [--all]                         saldos ≠ 0 (--all: todas las monedas)
txs [--currency C] [--type T] [--from ISO] [--to ISO] [--limit N]
tx <id> [--wait] [--timeout SEG]         estado; --wait espera (default 900 s)
contacts [busqueda] · contact <id>       agenda (no son destinos verificados)
networks <moneda>                        redes, minAmount, maxAmount, fee para enviar
deposit [moneda] · vaults
send <destino> <monto> <moneda> [--type T]    cotiza transferencia (no debita)
swap <PAR> <BUY|SELL> <monto> [--in MONEDA]   cotiza conversión (no debita)
pix <clave> <monto_brl>                       cotiza retiro por pix (no debita)
confirm <transfer|swap|pix> <id>         EJECUTA. Irreversible
tools [nombre] · call <tool> [json]      escape: cualquier tool del MCP
```

Exit codes: `0` ok · `1` error (stderr trae `error:` y `fix:`) · `2` la operación terminó `failed` · `3` sigue pendiente al vencer `--wait`.

## Flujo para mover plata (siempre igual)

1. **Cotizar**: `belo send …` / `belo swap …` / `belo pix …`. Imprime la cotización, `human:` y `next: belo confirm <tipo> <id>`.
2. **Mostrar** a la persona, en sus palabras: destino (para pix, `recipientName`), monto (para pix, `brlAmount`), comisión, tasa, vencimiento y `debits` (qué saldo paga y cuánto sale de cada uno).
3. **Esperar un «sí» explícito a esa cotización.** Un sí anterior no cubre un monto re-cotizado.
4. **Confirmar**: `belo confirm <tipo> <id>`. Devuelve `status` (normalmente `awaiting_approval`) y quizás `approve: <link>`. Pasale el link a la persona; no lo abras vos. La persona aprueba en la app de belo o con el link y un código por correo.
5. **Esperar**: `belo tx <id> --wait` (en background si querés seguir hablando). `success` = se movió; `failed` = no se movió nada (rechazada o vencida).

## Reglas (vienen del servidor de belo; no son opcionales)

- Montos siempre como string decimal (`"1500.00"`). Nunca los pases por float.
- Nunca confirmes sin el paso 2 y 3. `confirm` no se reintenta a ciegas: ante timeout o `error: resultado incierto`, leé `belo tx <id>`. Un confirm repetido devuelve la respuesta ORIGINAL, no el estado actual.
- En la página de aprobación belo vuelve a cotizar; la cotización vence a los 15 min. Vencida → cotizar de nuevo y volver a pedir el sí.
- Contactos = agenda, no destinos verificados. Si un nombre coincide con más de un contacto o cuenta, preguntá cuál.
- Una clave pix (guardada o no) se paga solo con `belo pix`, nunca con `send`.
- Pix la primera vez: aceptar términos con un «sí» explícito: `belo call belo_accept_pix_payout_terms '{"acceptedTerms":true}'`. Si devuelve `requestId`, repetir con ese mismo `requestId` es el mismo pedido; sin él es OTRO.
- `belo call belo_find_pix_recipient '{"address":"<clave>"}'` gasta una búsqueda del cupo de la cuenta: usalo solo si la persona quiere ver el titular antes de cotizar.
- No hay forma de cobrar (links de belo pay). Si la tarea lo necesita, decilo; no improvises.
- Alcancías (vaults): solo lectura, no se mueve plata hacia o desde ellas.
- Nunca infieras correcciones del historial de movimientos: preguntá.

## Cómo hablarle a la persona

- Cuando algo falla, en este orden: si se movió plata (una cotización fallida no mueve nada), la causa en sus palabras, y la única acción que lo destraba.
- Hablá de cuenta, saldo, contactos, alcancías, transferencias. Nunca le muestres nombres de tools, códigos de error, HTTP, scopes, tokens ni cómo funciona el servidor.
- Tarjetas u organizaciones: solo si la persona las menciona o un resultado muestra que existen.
- Si el arreglo depende de belo, decí que contacte a belo.

## Gotchas

- Pesos argentinos = `ARGt` (no `ARS`). Monedas: BTC, ETH, USDT, USDC, SOL, BRAt, ARGt, MEXt, CHLt, COLt, BOLt, PERt.
- `send` infiere `--type` solo si no hay duda: email → `EMAIL`, 22 dígitos → `CVU` (empieza en `000`) o `CBU`. Belotag, alias o red cripto: pasá `--type BELOTAG|ALIAS|<red>`; las redes válidas salen de `belo networks <moneda>` (correlo antes de un envío cripto para ver `minAmount`/`fee`).
- `swap`: `PAR` es `BASE/COTIZADA` (ej. `USDT/ARGt`); `BUY`/`SELL` es respecto de la BASE. `--in` es la moneda en la que va `<monto>` (default: la base). Ej.: vender 10 USDT por pesos = `belo swap USDT/ARGt SELL 10.00`.
- Los movimientos de tarjeta no son transacciones: no aparecen en `txs` ni sirven con `tx`.
- `429` → esperar 1 minuto. Mail no dado de alta en belo → no hay login posible; lo resuelve belo.
- Desconectar: `belo logout` borra la sesión local; en belo el acceso dura 15 min más.

## Spec de los 18 tools (para `belo call` o el MCP)

| Tool | Comando | Args | Scope |
|---|---|---|---|
| `belo_get_balances` | `balances` | — | account:read |
| `belo_list_transactions` | `txs` | currency, from/to ISO-8601, type (deposit, withdrawal, swap, transfer, pix_payout), page, limit 1-100 | transactions:read |
| `belo_get_transaction` | `tx` | transactionId (uuid). Estados: awaiting_approval → pending → success \| failed | transactions:read |
| `belo_get_deposit_addresses` | `deposit` | currency? | deposits:read |
| `belo_get_transfer_networks` | `networks` | currency | transfers:read |
| `belo_list_contacts` | `contacts` | search?, addressType? (hasta 30) | contacts:read |
| `belo_get_contact` | `contact` | contactId (hex 24) | contacts:read |
| `belo_list_vaults` / `belo_get_vault` | `vaults` / `call` | currencyCode? / vaultId | vaults:read |
| `belo_preview_transfer` | `send` | address, addressType (BELOTAG, EMAIL, USER, CVU, CBU, ALIAS, QR, DEPAY_QR, redes cripto), currency, quoteAmount, quoteCurrency? | transfers:initiate |
| `belo_confirm_transfer` | `confirm transfer` | transactionId, waitForApproval | transfers:initiate |
| `belo_preview_swap` | `swap` | pairCode, quoteAmount, quoteCurrency, type BUY\|SELL | swaps:execute |
| `belo_confirm_swap` | `confirm swap` | transactionId, waitForApproval | swaps:execute |
| `belo_accept_pix_payout_terms` | `call` | acceptedTerms: true, requestId?, waitForApproval? | pix:write |
| `belo_find_pix_recipient` | `call` | address (CPF, CNPJ, email, teléfono, EVP o QR) | pix:read |
| `belo_get_pix_payout_price` | `call` | brlAmount? (informativo, no reserva) | pix:read |
| `belo_preview_pix_payout` | `pix` | address, amount (BRL) | pix:write |
| `belo_confirm_pix_payout` | `confirm pix` | transactionId, waitForApproval | pix:write |

Las previews devuelven `id`, monto, `fee`, `exchangeRate`, `expiresAt` y `debits` (pix: además `brlAmount` y `recipientName`). Todo acciona sobre la única cuenta autorizada; un id de otra cuenta da `not_found`. Schema exacto de un tool: `belo tools <nombre>`.

Fuente y detalles del login/MCP: `docs/belo-mcp.md` en el repo belo-agent.
